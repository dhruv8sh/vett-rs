//! The agents that run reviews and write texts, by name. One is looked up each time it is
//! needed, so installing an agent needs no daemon restart, and a daemon without any starts.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use vett_agent_claude::ClaudeReviewAgent;
use vett_agent_codex::CodexAgent;
use vett_core::agent_adapter::{self, AgentAdapter};
use vett_core::agents;
use vett_core::error::{PortError, PortErrorKind};
use vett_core::ports::{BaseAdvisor, DraftWriter, ReviewAgent, StepAgent};
use vett_core::review::{ReviewSpec, StartedReview};
use vett_core::workflow::step::Role;

use crate::config::AgentsConfig;

/// How long a stopped agent may take to end: the longest of the adapters'.
pub const KILL_GRACE: Duration = vett_agent_claude::KILL_GRACE;

/// The adapter of `agent` running `program`: the one place an adapter is plugged in.
fn adapter(agent: &str, program: PathBuf, config: &AgentsConfig) -> Option<Arc<dyn AgentAdapter>> {
    Some(match agent {
        "claude" => Arc::new(
            ClaudeReviewAgent::new(program).with_user_settings(config.claude_user_settings),
        ),
        "codex" => Arc::new(CodexAgent::new(program)),
        _ => return None,
    })
}

/// The step port of `agent`, whether or not it is installed: for reading its output.
pub(crate) fn step_agent_named(agent: &str) -> Option<Arc<dyn StepAgent>> {
    adapter(agent, agent.into(), &AgentsConfig::default())?.steps()
}

/// Finds agents by name. Each answers why there is none: `Missing` with an install hint, or
/// `Invalid` for an agent that cannot do that work.
pub trait AgentLocator: Send + Sync {
    fn reviewer(&self, agent: &str) -> Result<Arc<dyn ReviewAgent>, PortError>;
    /// The agent that suggests base branches. None by default.
    fn advisor(&self, agent: &str) -> Result<Arc<dyn BaseAdvisor>, PortError> {
        Err(missing(agent, None))
    }
    /// The agent that writes pull request and issue texts. None by default.
    fn writer(&self, agent: &str) -> Result<Arc<dyn DraftWriter>, PortError> {
        Err(missing(agent, None))
    }
    /// The agent that does a workflow's step in `role`. None by default.
    fn steps(&self, agent: &str, _role: Role) -> Result<Arc<dyn StepAgent>, PortError> {
        Err(missing(agent, None))
    }
}

/// Always the same agent (tests, or an agent known to be there).
pub struct FixedAgent(pub Arc<dyn ReviewAgent>);

impl AgentLocator for FixedAgent {
    fn reviewer(&self, _: &str) -> Result<Arc<dyn ReviewAgent>, PortError> {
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
    fn reviewer(&self, _: &str) -> Result<Arc<dyn ReviewAgent>, PortError> {
        Ok(self.review.clone())
    }
    fn advisor(&self, _: &str) -> Result<Arc<dyn BaseAdvisor>, PortError> {
        Ok(self.advisor.clone())
    }
    fn writer(&self, _: &str) -> Result<Arc<dyn DraftWriter>, PortError> {
        Ok(self.writer.clone())
    }
}

/// Never an agent: every review start fails with this error.
pub struct MissingAgent(pub PortError);

impl AgentLocator for MissingAgent {
    fn reviewer(&self, _: &str) -> Result<Arc<dyn ReviewAgent>, PortError> {
        Err(self.0.clone())
    }
    fn advisor(&self, _: &str) -> Result<Arc<dyn BaseAdvisor>, PortError> {
        Err(self.0.clone())
    }
    fn writer(&self, _: &str) -> Result<Arc<dyn DraftWriter>, PortError> {
        Err(self.0.clone())
    }
}

/// The agents of this machine: each at its program in the config's `agents` section, else at
/// its name on the daemon's `PATH`. Every port comes through its [`AgentAdapter`], so reviews
/// only run with an adapter that meets the review contract.
pub struct InstalledAgents(pub AgentsConfig);

impl InstalledAgents {
    fn adapter(&self, agent: &str) -> Result<Arc<dyn AgentAdapter>, PortError> {
        let configured = self.0.programs.get(agent);
        let program = configured.cloned().unwrap_or_else(|| agent.into());
        match which::which(&program) {
            Ok(program) => adapter(agent, program, &self.0),
            // Known, only not installed.
            Err(_) if adapter(agent, program, &self.0).is_some() => {
                return Err(missing(agent, configured));
            }
            Err(_) => None,
        }
        .ok_or_else(|| {
            PortError::new(
                PortErrorKind::Invalid,
                format!("the agent `{agent}` is not available"),
            )
            .with_hint(format!(
                "set `agent.<class>.agent` to one of {}",
                agents::WRITERS.join(", ")
            ))
        })
    }
}

impl AgentLocator for InstalledAgents {
    fn reviewer(&self, agent: &str) -> Result<Arc<dyn ReviewAgent>, PortError> {
        agent_adapter::review_agent(self.adapter(agent)?.as_ref())
    }
    fn advisor(&self, agent: &str) -> Result<Arc<dyn BaseAdvisor>, PortError> {
        agent_adapter::base_advisor(self.adapter(agent)?.as_ref())
    }
    fn writer(&self, agent: &str) -> Result<Arc<dyn DraftWriter>, PortError> {
        agent_adapter::draft_writer(self.adapter(agent)?.as_ref())
    }
    fn steps(&self, agent: &str, role: Role) -> Result<Arc<dyn StepAgent>, PortError> {
        agent_adapter::step_agent(self.adapter(agent)?.as_ref(), role)
    }
}

/// The `Missing` error for an agent whose program cannot be found.
pub fn missing(agent: &str, configured: Option<&PathBuf>) -> PortError {
    let (message, hint) = match (configured, agents::find(agent)) {
        (Some(path), _) => (
            format!(
                "the agent `{}` (`[agents] {agent}` in the vett config) was not found",
                path.display()
            ),
            format!(
                "fix `[agents] {agent}` in the vett config, or remove it to use `{agent}` from PATH"
            ),
        ),
        (None, info) => {
            let title = info.map_or(agent, |a| a.title);
            let url = info.map_or("", |a| a.install_url);
            let mut start = title.chars();
            let first = start.next().map(|c| c.to_ascii_uppercase());
            let name: String = first.into_iter().chain(start).collect();
            (
                format!("{name} (`{agent}`) is not installed, or not on the vett daemon's PATH"),
                format!(
                    "install {title} ({url}), or set `[agents] {agent}` in the vett config to its \
                     path"
                ),
            )
        }
    };
    PortError::new(PortErrorKind::Missing, message).with_hint(hint)
}

/// The `ReviewAgent` the review service runs: locates the review's agent at every start.
pub(crate) struct LocatedAgent(pub Arc<dyn AgentLocator>);

#[async_trait]
impl ReviewAgent for LocatedAgent {
    async fn start(&self, spec: &ReviewSpec) -> Result<StartedReview, PortError> {
        self.0.reviewer(&spec.agent)?.start(spec).await
    }

    async fn reap(&self, log: &std::path::Path) -> Result<usize, PortError> {
        // The log does not say which agent wrote it; one looks only for its own processes. An
        // agent that cannot be found now left nothing to stop, or nothing we can name.
        let mut stopped = 0;
        for agent in agents::REVIEWERS {
            if let Ok(agent) = self.0.reviewer(agent) {
                stopped += agent.reap(log).await?;
            }
        }
        Ok(stopped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed(programs: &[(&str, PathBuf)]) -> InstalledAgents {
        let programs = programs.iter().map(|(a, p)| ((*a).to_owned(), p.clone()));
        InstalledAgents(AgentsConfig {
            programs: programs.collect(),
            ..AgentsConfig::default()
        })
    }

    #[test]
    fn every_agent_of_the_catalog_has_the_ports_it_claims() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        for info in agents::CATALOG {
            let bin = dir.path().join(info.name);
            std::fs::write(&bin, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            let found = installed(&[(info.name, bin)]);
            let (can, name) = (info.capabilities, info.name);
            assert_eq!(found.reviewer(name).is_ok(), can.review, "{name}");
            assert_eq!(found.advisor(name).is_ok(), can.advise, "{name}");
            assert_eq!(found.writer(name).is_ok(), can.draft, "{name}");
            let author = Role::Author { writes: true };
            assert_eq!(found.steps(name, author).is_ok(), can.interactive, "{name}");
            assert_eq!(
                found.steps(name, Role::Verifier).is_ok(),
                can.review,
                "{name}"
            );
        }
    }

    #[test]
    fn a_configured_program_that_does_not_exist_is_missing() {
        for agent in agents::WRITERS {
            let path = format!("/nonexistent/vett-test/{agent}");
            let e = installed(&[(agent, path.clone().into())])
                .writer(agent)
                .err()
                .unwrap();
            assert_eq!(e.kind, PortErrorKind::Missing);
            assert!(e.message.contains(&path), "{e}");
            assert!(e.hint.unwrap().contains(&format!("[agents] {agent}")));
        }
        let unknown = installed(&[]).writer("nope").err().unwrap();
        assert_eq!(unknown.kind, PortErrorKind::Invalid);
    }

    #[test]
    fn a_missing_agent_hints_at_installing_it() {
        let e = missing("claude", None);
        assert_eq!(e.kind, PortErrorKind::Missing);
        assert!(e.hint.unwrap().contains("install Claude Code"));
        assert!(
            missing("codex", None)
                .message
                .starts_with("The Codex CLI (`codex`)")
        );
    }
}
