//! Which review agent runs reviews. The agent is looked up each time a review starts, so
//! installing Claude Code needs no daemon restart, and a daemon without it still starts.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use vett_agent_claude::ClaudeReviewAgent;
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
/// else `claude` on the daemon's `PATH`.
pub struct ClaudeLocator {
    pub configured: Option<PathBuf>,
    /// `[agents] claude_user_settings`: see `ClaudeReviewAgent::with_user_settings`.
    pub user_settings: bool,
}

impl AgentLocator for ClaudeLocator {
    fn locate(&self) -> Result<Arc<dyn ReviewAgent>, PortError> {
        Ok(Arc::new(self.claude()?))
    }
    fn advisor(&self) -> Result<Arc<dyn BaseAdvisor>, PortError> {
        Ok(Arc::new(self.claude()?))
    }
    fn writer(&self) -> Result<Arc<dyn DraftWriter>, PortError> {
        Ok(Arc::new(self.claude()?))
    }
}

impl ClaudeLocator {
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
            configured: Some(bin),
        };
        assert!(locator.locate().is_ok());
    }

    #[test]
    fn missing_claude_without_config_hints_at_installing_it() {
        let e = missing_claude(None);
        assert_eq!(e.kind, PortErrorKind::Missing);
        assert!(e.hint.unwrap().contains("install Claude Code"));
    }
}
