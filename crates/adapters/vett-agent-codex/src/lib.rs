//! The Codex CLI (`codex`) as a vett agent: it writes pull request, issue and release
//! texts with one headless `codex exec`.
//!
//! It does not review. `codex exec` has a read-only sandbox, but it still loads the user's
//! `~/.codex/config.toml` (MCP servers, profiles) and the `AGENTS.md` files it finds, and
//! has no switch to turn them off, so it cannot meet the review contract of
//! [`vett_core::agent_adapter`]. vett rejects it for reviews.
//!
//! A draft runs in an empty scratch directory (so no project `AGENTS.md` is read) with the
//! read-only sandbox and no approvals. The prompt, the same one Claude Code gets, goes on
//! stdin; the answer is held to the draft's JSON Schema (`--output-schema`) and read from
//! the last-message file. Tokens come from the `--json` event stream; Codex reports no
//! price, so the run is not metered in money.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use vett_core::agent_adapter::{AgentAdapter, AgentCapabilities};
use vett_core::authoring::{Draft, DraftRequest};
use vett_core::cost::{AgentUsage, Metered};
use vett_core::draft_prompt::{author_prompt, draft_text_schema, guidance_text};
use vett_core::error::{PortError, PortErrorKind};
use vett_core::ports::DraftWriter;
use vett_core::review::ReviewGuide;
use vett_core::settings::AgentProfile;

/// How long codex may take to write a title and body.
pub const AUTHOR_TIMEOUT: Duration = Duration::from_secs(300);
const SCHEMA_FILE: &str = "schema.json";
const ANSWER_FILE: &str = "answer.txt";

#[derive(Debug, Clone)]
pub struct CodexAgent {
    binary: PathBuf,
    author_timeout: Duration,
}

impl CodexAgent {
    pub fn new(binary: PathBuf) -> Self {
        Self {
            binary,
            author_timeout: AUTHOR_TIMEOUT,
        }
    }

    /// Finds `codex` on `PATH`.
    pub fn discover() -> Option<Self> {
        which::which("codex").ok().map(Self::new)
    }

    /// Replaces [`AUTHOR_TIMEOUT`].
    #[must_use]
    pub fn with_author_timeout(mut self, timeout: Duration) -> Self {
        self.author_timeout = timeout;
        self
    }
}

impl AgentAdapter for CodexAgent {
    fn name(&self) -> &'static str {
        "codex"
    }
    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities {
            review: false,
            draft: true,
            advise: false,
            cost: false,
            interactive: true,
        }
    }
    fn writer(&self) -> Option<Arc<dyn DraftWriter>> {
        Some(Arc::new(self.clone()))
    }
}

/// `codex --effort`-like levels: Codex knows `low`, `medium`, `high` and `xhigh`.
fn reasoning_effort(effort: &str) -> &str {
    match effort {
        "max" => "xhigh",
        other => other,
    }
}

/// `codex exec` reading the prompt from stdin, in `dir`, read-only, with the profile's
/// model and effort (none: codex's defaults).
pub(crate) fn exec_args(dir: &Path, profile: &AgentProfile) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "exec".into(),
        "--skip-git-repo-check".into(),
        "--sandbox".into(),
        "read-only".into(),
        "--json".into(),
        "--output-schema".into(),
        dir.join(SCHEMA_FILE).display().to_string(),
        "--output-last-message".into(),
        dir.join(ANSWER_FILE).display().to_string(),
    ];
    if let Some(model) = &profile.model {
        args.push("--model".into());
        args.push(model.clone());
    }
    if let Some(effort) = &profile.effort {
        args.push("-c".into());
        args.push(format!(
            "model_reasoning_effort=\"{}\"",
            reasoning_effort(effort)
        ));
    }
    args.push("-".into());
    args
}

/// The whole prompt: the trusted guidance (if any) first, then the task with its
/// untrusted data. Codex has no separate system-prompt file.
pub(crate) fn full_prompt(request: &DraftRequest, guidance: &[ReviewGuide]) -> String {
    let task = author_prompt(request);
    match guidance_text(request, guidance) {
        Some(g) => format!("{g}\n\n{task}"),
        None => task,
    }
}

/// The JSON object in `text`, bare or inside a code fence.
fn json_object(text: &str) -> Option<Value> {
    let t = text.trim();
    if let Ok(v) = serde_json::from_str::<Value>(t)
        && v.is_object()
    {
        return Some(v);
    }
    let (start, end) = (t.find('{')?, t.rfind('}')?);
    serde_json::from_str(t.get(start..=end)?)
        .ok()
        .filter(Value::is_object)
}

/// Sums the token counts of the `turn.completed` events and finds the last agent message.
pub(crate) fn parse_events(stdout: &str) -> (Option<AgentUsage>, Option<String>) {
    let mut usage: Option<AgentUsage> = None;
    let mut last = None;
    for line in stdout.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match event.get("type").and_then(Value::as_str) {
            Some("turn.completed") => {
                let Some(u) = event.get("usage") else {
                    continue;
                };
                let n = |k: &str| u.get(k).and_then(Value::as_u64);
                let total = usage.get_or_insert_with(AgentUsage::default);
                let add = |a: Option<u64>, b: Option<u64>| match (a, b) {
                    (None, None) => None,
                    (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
                };
                total.input_tokens = add(total.input_tokens, n("input_tokens"));
                total.output_tokens = add(total.output_tokens, n("output_tokens"));
                total.cache_read_tokens = add(total.cache_read_tokens, n("cached_input_tokens"));
            }
            Some("item.completed") => {
                let item = event.get("item");
                let kind = item.and_then(|i| i.get("type")).and_then(Value::as_str);
                if kind == Some("agent_message")
                    && let Some(text) = item.and_then(|i| i.get("text")).and_then(Value::as_str)
                {
                    last = Some(text.to_string());
                }
            }
            _ => {}
        }
    }
    (usage, last)
}

/// The draft in codex's answer: the last-message file, else the last agent message.
pub(crate) fn parse_draft(
    answer_file: Option<&str>,
    last_message: Option<&str>,
    what: &str,
) -> Result<Draft, PortError> {
    let answer = answer_file
        .and_then(json_object)
        .or_else(|| last_message.and_then(json_object))
        .ok_or_else(|| PortError::internal(format!("codex returned no {what} text")))?;
    let field = |k: &str| answer.get(k).and_then(Value::as_str).map(str::to_string);
    match field("title") {
        Some(title) => Ok(Draft {
            title,
            body: field("body").unwrap_or_default(),
        }),
        None => Err(PortError::internal("codex's answer has no `title`")),
    }
}

fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.trim().lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

impl CodexAgent {
    async fn run_author(
        &self,
        request: &DraftRequest,
        guidance: &[ReviewGuide],
        profile: &AgentProfile,
        dir: &Path,
    ) -> Result<Metered<Draft>, PortError> {
        let schema = dir.join(SCHEMA_FILE);
        std::fs::write(&schema, draft_text_schema().to_string())
            .map_err(|e| PortError::internal(format!("cannot write {}: {e}", schema.display())))?;
        let what = request.what();
        let out = vett_proc::Cmd::new(&self.binary)
            .args(exec_args(dir, profile))
            .cwd(dir)
            .stdin(full_prompt(request, guidance))
            .timeout(self.author_timeout)
            .missing_hint(
                "install the Codex CLI (https://github.com/openai/codex), or set \
                 `[agents] codex` in the vett config to its path",
            )
            .output()
            .await?;
        if !out.success() {
            let err = last_lines(&out.stderr, 5);
            return Err(PortError::internal(if err.is_empty() {
                "codex failed".to_string()
            } else {
                format!("codex failed: {err}")
            }));
        }
        let (usage, last) = parse_events(&out.stdout);
        let answer = std::fs::read_to_string(dir.join(ANSWER_FILE)).ok();
        parse_draft(answer.as_deref(), last.as_deref(), what).map(|d| Metered::new(d, usage))
    }
}

#[async_trait]
impl DraftWriter for CodexAgent {
    async fn write_draft(
        &self,
        request: &DraftRequest,
        guidance: &[ReviewGuide],
        profile: &AgentProfile,
    ) -> Result<Metered<Draft>, PortError> {
        let scratch = tempfile::Builder::new()
            .prefix("vett-codex-author-")
            .tempdir()
            .map_err(|e| PortError::new(PortErrorKind::Internal, format!("scratch dir: {e}")))?;
        self.run_author(request, guidance, profile, scratch.path())
            .await
    }
}

#[cfg(test)]
mod tests;
