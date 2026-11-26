//! Reviews a pull request by running the `claude` CLI headlessly in a worktree.
//!
//! The process runs in its own process group; cancel sends SIGTERM, then SIGKILL after
//! [`KILL_GRACE`]. stdout (a single JSON document) is captured and parsed; stderr and a short
//! header go to the review log.

use std::fs::OpenOptions;
use std::io::Write as _;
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
use trd_core::review::{ReviewDraft, ReviewOutcome, ReviewSpec, StartedReview};

/// How long a cancelled review gets after SIGTERM before its group is killed.
pub const KILL_GRACE: Duration = Duration::from_secs(5);

const PROMPT_TEMPLATE: &str = include_str!("prompt.md");
const ALLOWED_TOOLS: [&str; 6] = [
    "Read",
    "Grep",
    "Glob",
    "Bash(git diff:*)",
    "Bash(git log:*)",
    "Bash(git show:*)",
];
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

fn build_prompt(spec: &ReviewSpec) -> String {
    PROMPT_TEMPLATE
        .replace("{title}", &spec.pr_title)
        .replace("{url}", &spec.pr_url)
        .replace("{base_rev}", &spec.base_rev)
        .replace("{head_rev}", &spec.head_rev)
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

/// Parses `s` as a draft, tolerating a fenced code block around the JSON.
fn parse_draft_text(s: &str) -> Option<Value> {
    let t = s.trim();
    if let Ok(v) = serde_json::from_str::<Value>(t) {
        return Some(v);
    }
    let start = t.find("```")?;
    let rest = &t[start + 3..];
    let rest = rest.split_once('\n').map_or(rest, |(_, r)| r);
    let end = rest.rfind("```")?;
    serde_json::from_str(rest[..end].trim()).ok()
}

fn draft_from_value(v: Value) -> Result<ReviewDraft, String> {
    let mut draft: ReviewDraft =
        serde_json::from_value(v).map_err(|e| format!("invalid review draft: {e}"))?;
    for c in &mut draft.comments {
        c.included = true;
    }
    Ok(draft)
}

/// Turns the process's stdout into an outcome; `stderr_tail` is added to failures.
fn interpret(stdout: &str, exit_ok: bool, exit_desc: &str, stderr_tail: &str) -> ReviewOutcome {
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
        Some(v) => match draft_from_value(v) {
            Ok(d) => ReviewOutcome::Drafted(d),
            Err(e) => with_stderr(e),
        },
        None => with_stderr("claude returned no structured review".to_string()),
    }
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
        "default".into(),
        "--allowedTools".into(),
    ];
    args.extend(ALLOWED_TOOLS.iter().map(|s| (*s).to_string()));
    args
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
        let log_err = |e: std::io::Error| {
            PortError::internal(format!("cannot open {}: {e}", spec.log.display()))
        };
        let mut log = open_log(&spec.log).map_err(log_err)?;
        let schema = draft_schema().to_string();
        let effort = spec.effort.as_str();
        let args = build_args(spec, &schema);
        let header = format!(
            "# {} -p <prompt> --output-format json --json-schema <schema> --effort {effort} \
             --permission-mode default --allowedTools {}\n# cwd {}\n# started {}\n",
            self.binary.display(),
            ALLOWED_TOOLS.join(" "),
            spec.cwd.display(),
            jiff::Timestamp::now(),
        );
        log.write_all(header.as_bytes()).map_err(log_err)?;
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
        let pgid = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw);
        let mut stdout_pipe = child.stdout.take();
        let reader = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(p) = stdout_pipe.as_mut() {
                let _ = p.read_to_end(&mut buf).await;
            }
            String::from_utf8_lossy(&buf).into_owned()
        });
        let log_path = spec.log.clone();
        let cancelled = Arc::new(Notify::new());
        let trigger = cancelled.clone();
        let done = async move {
            let status = tokio::select! {
                status = child.wait() => status,
                () = cancelled.notified() => {
                    signal_group(pgid, Signal::TERM);
                    if tokio::time::timeout(KILL_GRACE, child.wait()).await.is_err() {
                        signal_group(pgid, Signal::KILL);
                        let _ = child.wait().await;
                    }
                    // Grandchildren that ignored SIGTERM, still in the group, go too.
                    signal_group(pgid, Signal::KILL);
                    reader.abort();
                    return ReviewOutcome::Cancelled;
                }
            };
            let stdout = reader.await.unwrap_or_default();
            let status = match status {
                Ok(s) => s,
                Err(e) => return ReviewOutcome::Failed(format!("waiting for claude failed: {e}")),
            };
            let exit_desc = status.code().map_or_else(
                || format!("was killed by a signal ({status})"),
                |c| format!("exited with status {c}"),
            );
            let stderr_tail = std::fs::read_to_string(&log_path)
                .map(|t| last_lines(&t, STDERR_TAIL_LINES))
                .unwrap_or_default();
            let outcome = interpret(&stdout, status.success(), &exit_desc, &stderr_tail);
            if matches!(outcome, ReviewOutcome::Failed(_))
                && let Ok(mut f) = open_log(&log_path)
            {
                let _ = writeln!(f, "# stdout\n{stdout}");
            }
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

#[cfg(test)]
mod tests;
