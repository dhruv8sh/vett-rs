//! Which review agent runs reviews. The agent is looked up each time a review starts, so
//! installing Claude Code needs no daemon restart, and a daemon without it still starts.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use vett_agent_claude::ClaudeReviewAgent;
use vett_agent_codex::CodexAgent;
use vett_core::agent_adapter::{self, AgentAdapter};
use vett_core::error::{PortError, PortErrorKind};
use vett_core::ports::{BaseAdvisor, DraftWriter, ReviewAgent};
use vett_core::review::{ReviewSpec, StartedReview};

/// Finds the agent to run a review with.
pub trait AgentLocator: Send + Sync {
    /// The agent, or why there is none (a `Missing` error with an install hint).
    fn locate(&self) -> Result<Arc<dyn ReviewAgent>, PortError>;
    /// The agent that suggests base branches, or why there is none. None by default.
    fn advisor(&self) -> Result<Arc<dyn BaseAdvisor>, PortError> {
        Err(missing_claude(None))
    }
    /// The agent that writes pull request and issue texts, or why there is none. None by
    /// default.
    fn writer(&self) -> Result<Arc<dyn DraftWriter>, PortError> {
        Err(missing_claude(None))
    }
    /// The writer of the agent named `agent` (`agent.pr_issue.agent`). Claude's
    /// [`writer`](Self::writer) by default; other agents only where the locator knows them.
    fn writer_for(&self, agent: &str) -> Result<Arc<dyn DraftWriter>, PortError> {
        match agent {
            "claude" => self.writer(),
            other => Err(unknown_agent(other)),
        }
    }
}

/// The `Invalid` error for an agent this locator cannot run.
fn unknown_agent(agent: &str) -> PortError {
    PortError::new(
        PortErrorKind::Invalid,
        format!("the agent `{agent}` is not available"),
    )
    .with_hint("set `agent.<class>.agent` to `claude`")
}

/// Always the same agent (tests, or an agent known to be there).
pub struct FixedAgent(pub Arc<dyn ReviewAgent>);

impl AgentLocator for FixedAgent {
    fn locate(&self) -> Result<Arc<dyn ReviewAgent>, PortError> {
        Ok(self.0.clone())
    }
}

/// Fixed agents for reviews, base suggestions and texts (tests).
pub struct FixedAgents {
    pub review: Arc<dyn ReviewAgent>,
    pub advisor: Arc<dyn BaseAdvisor>,
    pub writer: Arc<dyn DraftWriter>,
}

impl AgentLocator for FixedAgents {
    fn locate(&self) -> Result<Arc<dyn ReviewAgent>, PortError> {
        Ok(self.review.clone())
    }
    fn advisor(&self) -> Result<Arc<dyn BaseAdvisor>, PortError> {
        Ok(self.advisor.clone())
    }
    fn writer(&self) -> Result<Arc<dyn DraftWriter>, PortError> {
        Ok(self.writer.clone())
    }
}

/// Never an agent: every review start fails with this error.
pub struct MissingAgent(pub PortError);

impl AgentLocator for MissingAgent {
    fn locate(&self) -> Result<Arc<dyn ReviewAgent>, PortError> {
        Err(self.0.clone())
    }
    fn advisor(&self) -> Result<Arc<dyn BaseAdvisor>, PortError> {
        Err(self.0.clone())
    }
    fn writer(&self) -> Result<Arc<dyn DraftWriter>, PortError> {
        Err(self.0.clone())
    }
}

/// Claude Code: `[agents] claude` when configured (a path, or a name looked up on `PATH`),
/// else `claude` on the daemon's `PATH`. Codex likewise with `[agents] codex`, for texts.
/// Every port comes through its [`AgentAdapter`], so reviews only run with an adapter that
/// meets the review contract.
pub struct ClaudeLocator {
    pub configured: Option<PathBuf>,
    /// `[agents] claude_user_settings`: see `ClaudeReviewAgent::with_user_settings`.
    pub user_settings: bool,
    /// `[agents] codex`.
    pub codex: Option<PathBuf>,
}

impl AgentLocator for ClaudeLocator {
    fn locate(&self) -> Result<Arc<dyn ReviewAgent>, PortError> {
        agent_adapter::review_agent(&self.claude()?)
    }
    fn advisor(&self) -> Result<Arc<dyn BaseAdvisor>, PortError> {
        agent_adapter::base_advisor(&self.claude()?)
    }
    fn writer(&self) -> Result<Arc<dyn DraftWriter>, PortError> {
        agent_adapter::draft_writer(&self.claude()?)
    }
    fn writer_for(&self, agent: &str) -> Result<Arc<dyn DraftWriter>, PortError> {
        agent_adapter::draft_writer(self.adapter(agent)?.as_ref())
    }
}

impl ClaudeLocator {
    /// The adapter of the agent named `agent`.
    fn adapter(&self, agent: &str) -> Result<Arc<dyn AgentAdapter>, PortError> {
        match agent {
            "claude" => Ok(Arc::new(self.claude()?)),
            "codex" => Ok(Arc::new(self.codex()?)),
            other => Err(unknown_agent(other)),
        }
    }

    fn codex(&self) -> Result<CodexAgent, PortError> {
        let found = match &self.codex {
            Some(path) => which::which(path).ok().map(CodexAgent::new),
            None => CodexAgent::discover(),
        };
        found.ok_or_else(|| match &self.codex {
            Some(path) => PortError::new(
                PortErrorKind::Missing,
                format!(
                    "the agent `{}` (`[agents] codex` in the vett config) was not found",
                    path.display()
                ),
            )
            .with_hint(
                "fix `[agents] codex` in the vett config, or remove it to use `codex` from PATH",
            ),
            None => PortError::new(
                PortErrorKind::Missing,
                "the Codex CLI (`codex`) is not installed, or not on the vett daemon's PATH",
            )
            .with_hint(
                "install the Codex CLI (https://github.com/openai/codex), or set `[agents] codex` \
                 in the vett config to its path",
            ),
        })
    }

    fn claude(&self) -> Result<ClaudeReviewAgent, PortError> {
        let found = match &self.configured {
            Some(path) => which::which(path).ok().map(ClaudeReviewAgent::new),
            None => ClaudeReviewAgent::discover(),
        };
        match found {
            Some(agent) => Ok(agent.with_user_settings(self.user_settings)),
            None => Err(missing_claude(self.configured.as_ref())),
        }
    }
}

/// The `Missing` error for a Claude Code binary that cannot be found.
pub fn missing_claude(configured: Option<&PathBuf>) -> PortError {
    match configured {
        Some(path) => PortError::new(
            PortErrorKind::Missing,
            format!(
                "the review agent `{}` (`[agents] claude` in the vett config) was not found",
                path.display()
            ),
        )
        .with_hint(
            "fix `[agents] claude` in the vett config, or remove it to use `claude` from PATH",
        ),
        None => PortError::new(
            PortErrorKind::Missing,
            "Claude Code (`claude`) is not installed, or not on the vett daemon's PATH",
        )
        .with_hint(
            "install Claude Code (https://docs.claude.com/en/docs/claude-code), or set \
             `[agents] claude` in the vett config to its path",
        ),
    }
}

/// The `ReviewAgent` the review service runs: locates the agent at every start.
pub(crate) struct LocatedAgent(pub Arc<dyn AgentLocator>);

#[async_trait]
impl ReviewAgent for LocatedAgent {
    async fn start(&self, spec: &ReviewSpec) -> Result<StartedReview, PortError> {
        self.0.locate()?.start(spec).await
    }

    async fn reap(&self, log: &std::path::Path) -> Result<usize, PortError> {
        // An agent that cannot be found now left nothing to stop, or nothing we can name.
        match self.0.locate() {
            Ok(agent) => agent.reap(log).await,
            Err(_) => Ok(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configured_binary_that_does_not_exist_is_missing() {
        let locator = ClaudeLocator {
            user_settings: false,
            codex: None,
            configured: Some(PathBuf::from("/nonexistent/vett-test/claude")),
        };
        let Err(e) = locator.locate() else {
            panic!("found a nonexistent binary");
        };
        assert_eq!(e.kind, PortErrorKind::Missing);
        assert!(e.message.contains("/nonexistent/vett-test/claude"), "{e}");
        assert!(e.hint.unwrap().contains("[agents] claude"));
    }

    #[test]
    fn a_configured_executable_is_used() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("claude");
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let locator = ClaudeLocator {
            user_settings: false,
            codex: None,
            configured: Some(bin),
        };
        assert!(locator.locate().is_ok());
    }

    #[test]
    fn a_configured_codex_writes_texts() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("codex");
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let locator = ClaudeLocator {
            user_settings: false,
            configured: Some(PathBuf::from("/nonexistent/vett-test/claude")),
            codex: Some(bin),
        };
        assert!(locator.writer_for("codex").is_ok());
        // Claude is still missing, and nothing else is known.
        assert_eq!(
            locator.writer_for("claude").err().unwrap().kind,
            PortErrorKind::Missing
        );
        assert_eq!(
            locator.writer_for("aider").err().unwrap().kind,
            PortErrorKind::Invalid
        );
    }

    #[test]
    fn a_missing_codex_is_missing() {
        let locator = ClaudeLocator {
            user_settings: false,
            configured: None,
            codex: Some(PathBuf::from("/nonexistent/vett-test/codex")),
        };
        let e = locator.writer_for("codex").err().unwrap();
        assert_eq!(e.kind, PortErrorKind::Missing);
        assert!(e.hint.unwrap().contains("[agents] codex"));
    }

    #[test]
    fn missing_claude_without_config_hints_at_installing_it() {
        let e = missing_claude(None);
        assert_eq!(e.kind, PortErrorKind::Missing);
        assert!(e.hint.unwrap().contains("install Claude Code"));
    }
}
