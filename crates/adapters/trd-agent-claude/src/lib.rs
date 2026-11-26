//! Reviews a pull request by running the `claude` CLI headlessly in a worktree.
//!
//! The process runs in its own process group; cancel sends SIGTERM, then SIGKILL after
//! [`KILL_GRACE`]. stdout (a single JSON document) is captured and parsed; stderr and a short
//! header go to the review log.

mod diff;

use std::fs::OpenOptions;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::FutureExt;
use rustix::process::{Pid, Signal, kill_process_group};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::sync::Notify;
use trd_core::error::{PortError, PortErrorKind};
use trd_core::ports::ReviewAgent;
use trd_core::review::{ReviewDraft, ReviewOutcome, ReviewSpec, Side, StartedReview};

use crate::diff::{DiffError, DiffInfo, parse_diff, run_git_diff};

/// How long a cancelled review gets after SIGTERM before its group is killed.
pub const KILL_GRACE: Duration = Duration::from_secs(5);

const PROMPT_TEMPLATE: &str = include_str!("prompt.md");
/// Read-only tools only, scoped to the worktree (a bare `Read` can read any file); the diff is handed over as files, so no Bash is needed.
const ALLOWED_TOOLS: [&str; 3] = ["Read(./**)", "Grep(./**)", "Glob(./**)"];
/// Largest stdout accepted from claude.
const STDOUT_CAP: usize = 16 * 1024 * 1024;
/// How long to wait for stdout to close once claude has exited and its group was killed.
const READ_GRACE: Duration = Duration::from_secs(3);
/// How much of the log is searched for the stderr tail.
const LOG_TAIL_BYTES: u64 = 64 * 1024;
/// Where the diff and file list are placed for the agent, relative to the worktree.
const HANDOFF_DIR: &str = ".trd-review";
const STDERR_TAIL_LINES: usize = 20;

#[derive(Debug, Clone)]
pub struct ClaudeReviewAgent {
    binary: PathBuf,
}

impl ClaudeReviewAgent {
    pub fn new(binary: PathBuf) -> Self {
        Self { binary }
    }

    /// Finds `claude` on `PATH`.
    pub fn discover() -> Option<Self> {
        which::which("claude").ok().map(Self::new)
    }
}

/// The JSON Schema the agent's structured output must follow (a `ReviewDraft`).
pub fn draft_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "verdict": { "type": "string", "enum": ["approve", "request_changes", "comment"] },
            "summary": { "type": "string" },
            "comments": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "line": { "type": "integer", "minimum": 1 },
                        "side": { "type": "string", "enum": ["left", "right"] },
                        "severity": { "type": "string", "enum": ["blocker", "major", "minor", "nit"] },
                        "body": { "type": "string" }
                    },
                    "required": ["path", "line", "side", "severity", "body"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["verdict", "summary", "comments"],
        "additionalProperties": false
    })
}

/// Fills `{key}` placeholders in one pass, so substituted text is never scanned again.
fn fill(template: &str, vars: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        if let Some((key, val)) = vars
            .iter()
            .find(|(k, _)| rest[1..].starts_with(k) && rest[1 + k.len()..].starts_with('}'))
        {
            out.push_str(val);
            rest = &rest[key.len() + 2..];
        } else {
            out.push('{');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

fn build_prompt(spec: &ReviewSpec) -> String {
    fill(
        PROMPT_TEMPLATE,
        &[
            ("title", &spec.pr_title),
            ("url", &spec.pr_url),
            ("base_rev", &spec.base_rev),
            ("head_rev", &spec.head_rev),
        ],
    )
}

fn signal_group(pgid: Option<Pid>, signal: Signal) {
    if let Some(pgid) = pgid {
        // The group may already be gone; nothing to do then.
        let _ = kill_process_group(pgid, signal);
    }
}

fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

fn open_log(path: &Path) -> std::io::Result<std::fs::File> {
    // Agent output may contain code and secrets: owner-only.
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
}

/// Parses `s` as JSON, tolerating prose or a fenced block around it (first `{` to last `}`).
fn parse_draft_text(s: &str) -> Option<Value> {
    let t = s.trim();
    if let Ok(v) = serde_json::from_str::<Value>(t) {
        return Some(v);
    }
    let (start, end) = (t.find('{')?, t.rfind('}')?);
    serde_json::from_str(t.get(start..=end)?).ok()
}

fn draft_from_value(v: Value, diff: &DiffInfo) -> Result<ReviewDraft, String> {
    let mut draft: ReviewDraft =
        serde_json::from_value(v).map_err(|e| format!("invalid review draft: {e}"))?;
    let mut unanchored = Vec::new();
    draft.comments.retain_mut(|c| {
        c.included = true;
        if c.body.trim().is_empty() {
            return false;
        }
        let path = c.path.trim().trim_start_matches("./").to_string();
        if c.line >= 1 && diff.contains(&path, c.side, c.line) {
            c.path = path;
            return true;
        }
        let side = if c.side == Side::Left {
            " (old file)"
        } else {
            ""
        };
        unanchored.push(format!(
            "- {path}:{}{side} \u{2014} {}",
            c.line,
            c.body.trim()
        ));
        false
    });
    // GitHub rejects the whole review for a comment outside the diff, so keep those in the text.
    if !unanchored.is_empty() {
        draft.summary = format!(
            "{}\n\nComments not anchored to the diff:\n{}",
            draft.summary.trim_end(),
            unanchored.join("\n")
        );
    }
    Ok(draft)
}

/// Turns the process's stdout into an outcome; `stderr_tail` is added to failures.
#[allow(clippy::single_match_else)]
fn interpret(
    stdout: &str,
    exit_ok: bool,
    exit_desc: &str,
    stderr_tail: &str,
    diff: &DiffInfo,
) -> ReviewOutcome {
    let with_stderr = |reason: String| {
        if stderr_tail.is_empty() {
            ReviewOutcome::Failed(reason)
        } else {
            ReviewOutcome::Failed(format!("{reason}\n{stderr_tail}"))
        }
    };
    let doc = serde_json::from_str::<Value>(stdout.trim()).ok();
    if let Some(doc) = &doc
        && doc.get("is_error").and_then(Value::as_bool) == Some(true)
    {
        let text = doc.get("result").and_then(Value::as_str).unwrap_or("");
        return ReviewOutcome::Failed(if text.is_empty() {
            "claude reported an error".to_string()
        } else {
            text.to_string()
        });
    }
    if !exit_ok {
        return with_stderr(format!("claude {exit_desc}"));
    }
    let Some(doc) = doc else {
        return with_stderr("claude produced output that is not JSON".to_string());
    };
    let candidate = match doc.get("structured_output") {
        Some(v) if v.is_object() => Some(v.clone()),
        _ => doc
            .get("result")
            .and_then(Value::as_str)
            .and_then(parse_draft_text),
    };
    match candidate {
        Some(v) => match draft_from_value(v, diff) {
            Ok(d) => ReviewOutcome::Drafted(d),
            Err(e) => with_stderr(e),
        },
        None => {
            let subtype = doc.get("subtype").and_then(Value::as_str).unwrap_or("none");
            with_stderr(format!(
                "claude returned no structured review (subtype {subtype})"
            ))
        }
    }
}

/// The tool list is variadic, so it goes last; the prompt follows `-p` directly.
fn build_args(spec: &ReviewSpec, schema: &str) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-p".into(),
        build_prompt(spec),
        "--output-format".into(),
        "json".into(),
        "--json-schema".into(),
        schema.into(),
        "--effort".into(),
        spec.effort.as_str().into(),
        "--permission-mode".into(),
        "dontAsk".into(),
        "--allowedTools".into(),
    ];
    args.extend(ALLOWED_TOOLS.iter().map(|s| (*s).to_string()));
    args
}

async fn spawn_retrying(
    cmd: &mut tokio::process::Command,
) -> std::io::Result<tokio::process::Child> {
    let mut attempt = 0;
    loop {
        match cmd.spawn() {
            // A just-written executable can briefly be busy.
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 5 => {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            other => return other,
        }
    }
}

/// Kills the process group when dropped while still armed, so dropping a run never leaves
/// claude (or its helpers) running.
struct GroupGuard(Option<Pid>);

impl GroupGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        signal_group(self.0, Signal::KILL);
    }
}

struct Capture {
    text: String,
    exceeded: bool,
}

/// Reads stdout up to the cap. Past it, the group is killed so claude cannot block on a full pipe.
async fn read_capped(mut pipe: Option<tokio::process::ChildStdout>, pgid: Option<Pid>) -> Capture {
    let mut buf = Vec::new();
    if let Some(p) = pipe.as_mut() {
        let _ = (&mut *p)
            .take(STDOUT_CAP as u64 + 1)
            .read_to_end(&mut buf)
            .await;
    }
    let exceeded = buf.len() > STDOUT_CAP;
    if exceeded {
        signal_group(pgid, Signal::KILL);
        buf.clear();
    }
    Capture {
        text: String::from_utf8_lossy(&buf).into_owned(),
        exceeded,
    }
}

/// The last `n` lines written to the log after `from`.
fn log_tail(path: &Path, from: u64, n: usize) -> String {
    let read = || -> std::io::Result<String> {
        let mut f = std::fs::File::open(path)?;
        let len = f.metadata()?.len();
        f.seek(SeekFrom::Start(
            from.max(len.saturating_sub(LOG_TAIL_BYTES)),
        ))?;
        let mut bytes = Vec::new();
        f.read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    };
    last_lines(&read().unwrap_or_default(), n)
}

/// Writes the diff and the changed-file list where the agent can read them.
fn write_handoff(cwd: &Path, diff: &str, info: &DiffInfo) -> std::io::Result<()> {
    let dir = cwd.join(HANDOFF_DIR);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("diff.patch"), diff)?;
    let mut files = info.files.join("\n");
    files.push('\n');
    std::fs::write(dir.join("files.txt"), files)
}

/// SIGTERM, then SIGKILL after the grace period, then SIGKILL for stragglers in the group.
async fn terminate(child: &mut tokio::process::Child, pgid: Option<Pid>) {
    signal_group(pgid, Signal::TERM);
    if tokio::time::timeout(KILL_GRACE, child.wait())
        .await
        .is_err()
    {
        signal_group(pgid, Signal::KILL);
        let _ = child.wait().await;
    }
    signal_group(pgid, Signal::KILL);
}

#[async_trait]
impl ReviewAgent for ClaudeReviewAgent {
    async fn start(&self, spec: &ReviewSpec) -> Result<StartedReview, PortError> {
        if !spec.cwd.is_dir() {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("review directory {} does not exist", spec.cwd.display()),
            ));
        }
        if let Some(dir) = spec.log.parent() {
            std::fs::create_dir_all(dir).map_err(|e| {
                PortError::internal(format!("cannot create {}: {e}", dir.display()))
            })?;
        }
        let diff_text = match run_git_diff(&spec.cwd, &spec.base_rev, &spec.head_rev).await {
            Ok(t) => t,
            Err(DiffError::TooLarge(n)) => {
                let reason = format!("diff too large to review ({} MiB)", n.div_ceil(1024 * 1024));
                return Ok(StartedReview {
                    cancel: Box::new(|| {}),
                    done: async move { ReviewOutcome::Failed(reason) }.boxed(),
                });
            }
            Err(DiffError::Failed(m)) => return Err(PortError::internal(m)),
        };
        let diff_info = parse_diff(&diff_text);
        write_handoff(&spec.cwd, &diff_text, &diff_info)
            .map_err(|e| PortError::internal(format!("cannot write the review diff: {e}")))?;
        let log_err = |e: std::io::Error| {
            PortError::internal(format!("cannot open {}: {e}", spec.log.display()))
        };
        let mut log = open_log(&spec.log).map_err(log_err)?;
        let effort = spec.effort.as_str();
        let args = build_args(spec, &draft_schema().to_string());
        let header = format!(
            "# {} -p <prompt> --output-format json --json-schema <schema> --effort {effort} \
             --permission-mode dontAsk --allowedTools {}\n# cwd {}\n# started {}\n",
            self.binary.display(),
            ALLOWED_TOOLS.join(" "),
            spec.cwd.display(),
            jiff::Timestamp::now(),
        );
        log.write_all(header.as_bytes()).map_err(log_err)?;
        let header_end = log.metadata().map_err(log_err)?.len();
        let stderr_log = log.try_clone().map_err(log_err)?;
        let mut cmd = tokio::process::Command::new(&self.binary);
        cmd.args(&args)
            .current_dir(&spec.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(stderr_log))
            .process_group(0);
        let mut child = spawn_retrying(&mut cmd).await.map_err(|e| {
            let kind = if e.kind() == std::io::ErrorKind::NotFound {
                PortErrorKind::Missing
            } else {
                PortErrorKind::Internal
            };
            PortError::new(kind, format!("cannot start {}: {e}", self.binary.display()))
        })?;
        // The child leads its own group, so its pid is the group id.
        let pgid = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw);
        let guard = GroupGuard(pgid);
        let mut reader = tokio::spawn(read_capped(child.stdout.take(), pgid));
        let log_path = spec.log.clone();
        let cancelled = Arc::new(Notify::new());
        let trigger = cancelled.clone();
        let done = async move {
            // Capture the whole guard (not just its field) so it drops with this future.
            let mut guard = guard;
            let outcome = tokio::select! {
                () = cancelled.notified() => {
                    terminate(&mut child, pgid).await;
                    reader.abort();
                    ReviewOutcome::Cancelled
                }
                out = async {
                    let status = child.wait().await;
                    // Anything claude left behind must not keep the output pipe open.
                    signal_group(pgid, Signal::KILL);
                    let capture = tokio::time::timeout(READ_GRACE, &mut reader).await;
                    (status, capture)
                } => {
                    finish(out, &log_path, header_end, &diff_info)
                }
            };
            guard.disarm();
            outcome
        }
        .boxed();
        Ok(StartedReview {
            // `notify_one` stores a permit, so a cancel before `done` is polled still counts.
            cancel: Box::new(move || trigger.notify_one()),
            done,
        })
    }
}

type Waited = (
    std::io::Result<std::process::ExitStatus>,
    Result<Result<Capture, tokio::task::JoinError>, tokio::time::error::Elapsed>,
);

fn finish(out: Waited, log_path: &Path, header_end: u64, diff: &DiffInfo) -> ReviewOutcome {
    let (status, capture) = out;
    let status = match status {
        Ok(s) => s,
        Err(e) => return ReviewOutcome::Failed(format!("waiting for claude failed: {e}")),
    };
    let capture = match capture {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => return ReviewOutcome::Failed(format!("reading claude output failed: {e}")),
        Err(_) => {
            return ReviewOutcome::Failed(
                "claude's output did not close after it exited".to_string(),
            );
        }
    };
    if capture.exceeded {
        return ReviewOutcome::Failed(format!(
            "claude output exceeded {} MiB",
            STDOUT_CAP / (1024 * 1024)
        ));
    }
    let exit_desc = status.code().map_or_else(
        || format!("was killed by a signal ({status})"),
        |c| format!("exited with status {c}"),
    );
    let stderr_tail = log_tail(log_path, header_end, STDERR_TAIL_LINES);
    let outcome = interpret(
        &capture.text,
        status.success(),
        &exit_desc,
        &stderr_tail,
        diff,
    );
    if matches!(outcome, ReviewOutcome::Failed(_))
        && let Ok(mut f) = open_log(log_path)
    {
        let _ = writeln!(f, "# stdout\n{}", capture.text);
    }
    outcome
}

#[cfg(test)]
mod tests;
