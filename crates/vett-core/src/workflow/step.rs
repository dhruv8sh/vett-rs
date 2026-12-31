//! One headless call of an agent: what it is to do, how its program is run, and how it ended.
//!
//! The program gets the prompt on its input and answers once, to a JSON Schema. Its exit is
//! the end of the step, and the answer says what it did: neither is guessed from a screen.

use std::path::PathBuf;

use futures::future::BoxFuture;
use serde_json::Value;

use crate::cost::AgentUsage;

/// The schema's file in a step's directory, for agents that take one.
pub const SCHEMA_FILE: &str = "schema.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Suggests a graph. It reads, at most.
    Planner,
    /// Does a step; `writes`: it may change the worktree.
    Author { writes: bool },
    /// Judges a step. It reads only, and nothing in the worktree configures it: what it judges
    /// may try to.
    Verifier,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// Its name in the catalog.
    pub agent: String,
    pub role: Role,
    /// What people call its session.
    pub title: String,
    /// Empty: for none.
    pub task: String,
    /// Empty: for none.
    pub project: String,
    /// Empty: a private directory with nothing of the person's.
    pub cwd: PathBuf,
    pub prompt: String,
    pub schema: Value,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// For an author that writes.
    pub permission_mode: Option<String>,
}

/// How an agent's program is run for a step. The prompt goes to its input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepCommand {
    pub argv: Vec<String>,
    /// Not the step's when the agent would load instructions from there.
    pub cwd: PathBuf,
}

/// What a line of an agent's output is good for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    /// For whoever looks on.
    pub show: Option<String>,
    /// Reading the answer needs it.
    pub keep: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StepEnd {
    /// The answer, or why there is none.
    pub answer: Result<Value, String>,
    /// `None`: not reported.
    pub usage: Option<AgentUsage>,
    /// What a person should know of it, such as what it was not allowed to do.
    pub notes: Vec<String>,
}

pub struct StartedStep {
    /// Its session in the daemon.
    pub session: String,
    /// Must be polled to its end.
    pub done: BoxFuture<'static, StepEnd>,
}

/// A command run in a task's worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub project: crate::ids::ProjectId,
    pub task: crate::ids::TaskId,
    /// What people call it: its task and step.
    pub title: String,
    pub task_slug: String,
    pub project_name: String,
    pub command: String,
    pub cwd: PathBuf,
    /// It only waits: it takes no place in the build queue.
    pub waits: bool,
}

pub struct StartedCheck {
    /// What stops it.
    pub id: String,
    /// The session that shows its output, when there is one. Its end leaves the command at work.
    pub session: Option<String>,
    /// The end of its output; with why it failed, if it did.
    pub done: BoxFuture<'static, Result<String, (String, String)>>,
}
