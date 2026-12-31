//! The seam between vett and a coding agent (Claude Code, Codex CLI, ...).
//!
//! An [`AgentAdapter`] names an agent, declares what it can do in [`AgentCapabilities`],
//! and hands out the ports for the work it supports: reviews ([`ReviewAgent`]), base
//! suggestions ([`BaseAdvisor`]) and pull request, issue and release texts
//! ([`DraftWriter`]). Interactive sessions in a worktree are started by the launchers in
//! `vett-launch`, which already know each agent's command line.
//!
//! # The review contract
//!
//! A review runs an agent on a pull request anyone could have written, so the agent must
//! be safe against a prompt-injected diff. An adapter may set
//! [`AgentCapabilities::review`] only if every review it starts:
//!
//! - gives the agent read-only tools, scoped to the checkout (no shell, no writes, no
//!   network);
//! - loads no settings, hooks, MCP servers, slash commands or instruction files from the
//!   checkout under review;
//! - returns the draft as structured output vett checks before anything is posted.
//!
//! [`review_agent`] is the only way vett gets an adapter's review port, and it rejects an
//! adapter that does not declare this, even if it returns one.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::error::{PortError, PortErrorKind};
use crate::ports::{BaseAdvisor, DraftWriter, ReviewAgent, StepAgent};
use crate::workflow::step::Role;

/// What vett can use an agent for. Every flag defaults to false.
#[allow(clippy::struct_excessive_bools)] // independent capability flags, not a state machine
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AgentCapabilities {
    /// It meets the review contract (see the module docs) and returns a review port.
    pub review: bool,
    /// It runs once headless with a prompt and returns an answer to a JSON Schema: it can
    /// write pull request, issue and release texts.
    pub draft: bool,
    /// It can suggest the base branch of a new task.
    pub advise: bool,
    /// It reports what a run cost (tokens and money), so vett can meter it.
    pub cost: bool,
    /// `vett-launch` can start it interactively in a worktree.
    pub interactive: bool,
}

impl AgentCapabilities {
    /// Whether it supports anything.
    pub fn any(self) -> bool {
        self != Self::default()
    }
}

/// One coding agent vett can drive.
pub trait AgentAdapter: Send + Sync {
    /// The agent's name in settings and on the command line (`agent.<class>.agent`).
    fn name(&self) -> &'static str;

    /// What it supports: what the [catalog](crate::agents) says of it. Must agree with the
    /// ports below.
    fn capabilities(&self) -> AgentCapabilities {
        crate::agents::find(self.name())
            .map(|a| a.capabilities)
            .unwrap_or_default()
    }

    /// The review port; only called by [`review_agent`] for an adapter that declares
    /// [`AgentCapabilities::review`]. None by default.
    fn review(&self) -> Option<Arc<dyn ReviewAgent>> {
        None
    }

    /// The base advisor. None by default.
    fn advisor(&self) -> Option<Arc<dyn BaseAdvisor>> {
        None
    }

    /// The text writer. None by default.
    fn writer(&self) -> Option<Arc<dyn DraftWriter>> {
        None
    }

    /// Does the steps of workflows. None by default.
    fn steps(&self) -> Option<Arc<dyn StepAgent>> {
        None
    }
}

/// The adapter's port for a step in `role`. `Invalid` when it has none, or cannot be held to
/// what the review contract asks of a verifier.
pub fn step_agent(adapter: &dyn AgentAdapter, role: Role) -> Result<Arc<dyn StepAgent>, PortError> {
    let hint = "give the step to another agent, e.g. `claude`";
    if role == Role::Verifier && !adapter.capabilities().review {
        return Err(unsupported(
            adapter,
            "verify (no safe read-only mode)",
            hint,
        ));
    }
    adapter
        .steps()
        .ok_or_else(|| unsupported(adapter, "do the steps of a workflow", hint))
}

fn unsupported(adapter: &dyn AgentAdapter, what: &str, hint: &str) -> PortError {
    PortError::new(
        PortErrorKind::Invalid,
        format!("the agent `{}` cannot {what}", adapter.name()),
    )
    .with_hint(hint.to_string())
}

/// The adapter's review port, if it meets the review contract. `Invalid` otherwise: vett
/// never reviews with an agent that cannot be held to read-only tools and an isolated
/// configuration.
pub fn review_agent(adapter: &dyn AgentAdapter) -> Result<Arc<dyn ReviewAgent>, PortError> {
    let hint = "reviews need an agent with read-only tools that loads nothing from the \
                checkout; set `agent.review.agent` to `claude`";
    if !adapter.capabilities().review {
        return Err(unsupported(
            adapter,
            "review pull requests safely (no read-only mode)",
            hint,
        ));
    }
    adapter
        .review()
        .ok_or_else(|| unsupported(adapter, "review pull requests", hint))
}

/// The adapter's text writer. `Invalid` when it has none.
pub fn draft_writer(adapter: &dyn AgentAdapter) -> Result<Arc<dyn DraftWriter>, PortError> {
    let hint = "set `agent.pr_issue.agent` to an agent that can write texts, e.g. `claude`";
    match adapter.writer() {
        Some(w) if adapter.capabilities().draft => Ok(w),
        _ => Err(unsupported(
            adapter,
            "write pull request and issue texts",
            hint,
        )),
    }
}

/// The adapter's base advisor. `Invalid` when it has none.
pub fn base_advisor(adapter: &dyn AgentAdapter) -> Result<Arc<dyn BaseAdvisor>, PortError> {
    let hint = "set `agent.helper.agent` to an agent that can suggest bases, e.g. `claude`";
    match adapter.advisor() {
        Some(a) if adapter.capabilities().advise => Ok(a),
        _ => Err(unsupported(adapter, "suggest a base branch", hint)),
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;

    use super::*;
    use crate::review::{ReviewSpec, StartedReview};

    struct NoopReview;

    #[async_trait]
    impl ReviewAgent for NoopReview {
        async fn start(&self, _: &ReviewSpec) -> Result<StartedReview, PortError> {
            Err(PortError::internal("not used"))
        }
    }

    /// Returns a review port but does not claim the review contract.
    struct Sloppy;

    impl AgentAdapter for Sloppy {
        fn name(&self) -> &'static str {
            "sloppy"
        }
        fn capabilities(&self) -> AgentCapabilities {
            AgentCapabilities {
                draft: true,
                ..AgentCapabilities::default()
            }
        }
        fn review(&self) -> Option<Arc<dyn ReviewAgent>> {
            Some(Arc::new(NoopReview))
        }
    }

    struct Safe;

    impl AgentAdapter for Safe {
        fn name(&self) -> &'static str {
            "safe"
        }
        fn capabilities(&self) -> AgentCapabilities {
            AgentCapabilities {
                review: true,
                ..AgentCapabilities::default()
            }
        }
        fn review(&self) -> Option<Arc<dyn ReviewAgent>> {
            Some(Arc::new(NoopReview))
        }
    }

    #[test]
    fn an_adapter_without_the_review_contract_is_rejected_for_reviews() {
        let Err(e) = review_agent(&Sloppy) else {
            panic!("reviewed with an adapter that has no read-only mode");
        };
        assert_eq!(e.kind, PortErrorKind::Invalid);
        assert!(e.message.contains("sloppy"), "{e}");
        assert!(e.hint.unwrap().contains("agent.review.agent"));
    }

    #[test]
    fn an_adapter_with_the_review_contract_reviews() {
        assert!(review_agent(&Safe).is_ok());
    }

    #[test]
    fn a_declared_capability_without_its_port_is_rejected() {
        // Sloppy declares `draft` but returns no writer.
        assert!(draft_writer(&Sloppy).is_err());
        assert!(base_advisor(&Safe).is_err());
    }
}
