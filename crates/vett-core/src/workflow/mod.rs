//! Workflows: the graph of steps a task's work goes through, and its runs. What a run does
//! next is decided here without I/O; `services::workflows` carries it out.
//!
//! The graph has the JSON of `vett_api::workflow`, which the daemon relies on to convert.

pub mod plan;
pub mod prompt;
pub mod schedule;
pub mod step;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::ids::{ProjectId, TaskId, WorkflowId, WorkflowRunId};

/// The most steps of one workflow.
pub const MAX_NODES: usize = 40;
/// How often a verifier's findings go back to the author by themselves.
pub const MAX_RETRIES: u32 = 2;
/// The most times one step may send the work back by itself.
pub const MAX_ROUNDS: u32 = 5;
/// The most steps that change nothing running side by side.
pub const MAX_READERS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    /// An agent's session of its own.
    #[default]
    Agent,
    /// A command; its exit code decides.
    Check,
    /// A person says to go on.
    Approval,
}

/// Which agent does a step, and how. Unset: the project's settings.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// A loop: a step whose problems send the work back to an earlier one.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Redo {
    /// The step to go back to. It and all that came after it run again.
    pub step: String,
    /// How often, before a person is asked.
    pub times: u32,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub kind: NodeKind,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_by: Option<Assignment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_by: Option<Assignment>,
    #[serde(default)]
    pub writes: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// `Check` only: it waits for something elsewhere, such as CI, and takes no place in the
    /// build queue.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waits: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub done_when: Vec<String>,
    /// A check, or an agent that changes no files: what happens when it finds problems. Unset:
    /// a failed check fails the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redo: Option<Redo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<(f32, f32)>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Graph {
    pub nodes: Vec<Node>,
}

impl Graph {
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }
}

/// A workflow someone saved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Workflow {
    pub id: WorkflowId,
    pub name: String,
    pub description: String,
    pub graph: Graph,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Planning,
    Draft,
    Running,
    Waiting,
    Done,
    Failed,
    Cancelled,
}

impl RunState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planning => "planning",
            Self::Draft => "draft",
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    /// Steps may start, now or once a person acts.
    pub fn approved(self) -> bool {
        matches!(self, Self::Running | Self::Waiting | Self::Failed)
    }

    /// Nothing happens in it any more, unless a person tries a failed step again.
    pub fn ended(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeState {
    #[default]
    Pending,
    Running,
    Verifying,
    Waiting,
    Passed,
    Failed,
    Skipped,
}

impl NodeState {
    pub fn settled(self) -> bool {
        matches!(self, Self::Passed | Self::Skipped)
    }
}

/// One try at a step.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Attempt {
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub verifier_session: Option<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub findings: Vec<String>,
    /// What is known of it, verification included.
    #[serde(default)]
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct NodeRun {
    pub state: NodeState,
    #[serde(default)]
    pub attempts: Vec<Attempt>,
    #[serde(default)]
    pub reason: Option<String>,
    /// What the person who tried it again added.
    #[serde(default)]
    pub note: Option<String>,
    /// Rejections since a person last said to try it.
    #[serde(default)]
    pub rejected: u32,
    /// How often it sent the work back, since its loop began.
    #[serde(default)]
    pub rounds: u32,
    /// It failed, and the work is to go back as its `redo` says.
    #[serde(default)]
    pub back: bool,
    /// The work is done and only its verification is missing.
    #[serde(default)]
    pub unverified: bool,
    /// A person let it pass; it did not by itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_hand: bool,
    /// The worktree's files before its first attempt.
    #[serde(default)]
    pub before: Option<String>,
}

/// A task going through a workflow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowRun {
    pub id: WorkflowRunId,
    pub task: TaskId,
    pub task_slug: String,
    pub project: ProjectId,
    pub project_name: String,
    #[serde(default)]
    pub workflow: Option<String>,
    pub state: RunState,
    pub graph: Graph,
    #[serde(default)]
    pub nodes: BTreeMap<String, NodeRun>,
    #[serde(default)]
    pub why: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub planning_session: Option<String>,
    #[serde(default)]
    pub cost_usd: f64,
    /// Some agent did not say what it cost.
    #[serde(default)]
    pub cost_unknown: bool,
    #[serde(default)]
    pub cost_cap_usd: Option<f64>,
    /// Why nothing new starts until a person approves again.
    #[serde(default)]
    pub hold: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl WorkflowRun {
    pub fn node_state(&self, id: &str) -> NodeState {
        self.nodes.get(id).map_or(NodeState::Pending, |n| n.state)
    }

    pub fn node_mut(&mut self, id: &str) -> &mut NodeRun {
        self.nodes.entry(id.to_owned()).or_default()
    }

    /// Adds what an agent cost; `None`: it did not say. `node`: whose last attempt it is.
    pub fn add_cost(&mut self, node: Option<&str>, usd: Option<f64>) {
        let Some(usd) = usd else {
            self.cost_unknown = true;
            return;
        };
        self.cost_usd += usd;
        if let Some(attempt) = node.and_then(|n| self.node_mut(n).attempts.last_mut()) {
            attempt.cost_usd = Some(attempt.cost_usd.unwrap_or(0.0) + usd);
        }
    }
}

/// What an [`Assignment`] can name.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Options {
    pub agents: Vec<AgentOption>,
    pub profiles: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentOption {
    pub name: String,
    pub title: String,
    pub installed: bool,
    pub models: Vec<String>,
    pub efforts: Vec<String>,
    pub can_verify: bool,
}

/// Of a check without a command.
pub(crate) const NO_COMMAND: &str = "the check has no command";

/// What is wrong with `graph`, each with the node it is about; empty: it can run. The same as
/// `vett_api::workflow::validate`, and that each assignment can be handed to an agent's CLI.
pub fn validate(graph: &Graph) -> Vec<(Option<String>, String)> {
    let mut wrong = Vec::new();
    if graph.nodes.is_empty() {
        wrong.push((None, "the workflow has no steps".to_owned()));
    }
    if graph.nodes.len() > MAX_NODES {
        wrong.push((None, format!("more than {MAX_NODES} steps")));
    }
    let mut ids = BTreeSet::new();
    for n in &graph.nodes {
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
        if n.id.is_empty() || !n.id.chars().all(plain) {
            wrong.push((
                Some(n.id.clone()),
                format!("`{}` is not a valid id (letters, digits, `-`, `_`)", n.id),
            ));
        }
        if !ids.insert(n.id.as_str()) {
            wrong.push((
                Some(n.id.clone()),
                format!("two steps are called `{}`", n.id),
            ));
        }
    }
    for n in &graph.nodes {
        validate_node(graph, n, &ids, &mut |why| {
            wrong.push((Some(n.id.clone()), why));
        });
    }
    let stuck = stuck(graph);
    if !stuck.is_empty() {
        wrong.push((
            stuck.first().cloned(),
            format!("these steps wait for each other: {}", stuck.join(", ")),
        ));
    }
    wrong
}

fn validate_node(graph: &Graph, n: &Node, ids: &BTreeSet<&str>, say: &mut impl FnMut(String)) {
    if n.title.trim().is_empty() {
        say("it has no title".into());
    }
    for need in n.needs.iter().filter(|need| !ids.contains(need.as_str())) {
        say(format!("it needs `{need}`, which is not a step"));
    }
    if let Some(redo) = &n.redo {
        if n.kind == NodeKind::Approval || n.writes {
            say("only a check, or an agent that changes no files, can send work back".into());
        }
        if !(1..=MAX_ROUNDS).contains(&redo.times) {
            say(format!("it can go back 1 to {MAX_ROUNDS} times"));
        }
        let to = graph.nodes.iter().find(|o| o.id == redo.step);
        if !before(graph, &n.id).contains(redo.step.as_str()) {
            say(format!(
                "it goes back to `{}`, which is not a step before it",
                redo.step
            ));
        } else if to.is_some_and(|o| o.kind != NodeKind::Agent) {
            say(format!(
                "it goes back to `{}`, where no agent works",
                redo.step
            ));
        }
    }
    let command = n.command.as_deref().is_some_and(|c| !c.trim().is_empty());
    match n.kind {
        NodeKind::Agent if n.goal.trim().is_empty() => say("the agent has no goal".into()),
        NodeKind::Check if !command => say(NO_COMMAND.into()),
        _ => {}
    }
    if n.kind != NodeKind::Check && n.command.is_some() {
        say("only a check has a command".into());
    }
    if n.kind != NodeKind::Agent && (n.run_by.is_some() || n.verify_by.is_some() || n.writes) {
        say("only an agent's step has an agent, a verifier or writes".into());
    }
    for a in [&n.run_by, &n.verify_by].into_iter().flatten() {
        // They become arguments of a program.
        for (what, value) in [("model", &a.model), ("effort", &a.effort)] {
            if let Some(v) = value
                && (v.is_empty()
                    || v.starts_with('-')
                    || v.chars()
                        .any(|c| c.is_control() || c.is_whitespace() || c == '"'))
            {
                say(format!("`{}` is not a valid {what}", v.escape_debug()));
            }
        }
    }
}

/// All steps that come before `id`, however far.
pub fn before<'a>(graph: &'a Graph, id: &str) -> BTreeSet<&'a str> {
    let needs = |id: &str| graph.nodes.iter().find(|n| n.id == id).map(|n| &n.needs);
    let mut found = BTreeSet::new();
    let mut left: Vec<&str> = needs(id)
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect();
    while let Some(id) = left.pop() {
        if found.insert(id) {
            left.extend(needs(id).into_iter().flatten().map(String::as_str));
        }
    }
    found
}

/// The steps in or behind a circle. Unknown needs are ignored.
fn stuck(graph: &Graph) -> Vec<String> {
    let known: BTreeSet<&str> = graph.nodes.iter().map(|n| n.id.as_str()).collect();
    let mut placed: BTreeSet<&str> = BTreeSet::new();
    let mut left: Vec<&Node> = graph.nodes.iter().collect();
    while !left.is_empty() {
        let (now, later): (Vec<&Node>, Vec<&Node>) = left.into_iter().partition(|n| {
            let mut needs = n.needs.iter().map(String::as_str);
            needs.all(|need| !known.contains(need) || placed.contains(need))
        });
        if now.is_empty() {
            return later.iter().map(|n| n.id.clone()).collect();
        }
        placed.extend(now.iter().map(|n| n.id.as_str()));
        left = later;
    }
    Vec::new()
}

/// What `graph` asks for that `options` do not have: agents that are not installed or cannot
/// verify, efforts and profiles nobody knows. Models may be newer than vett, so any is taken.
pub fn unavailable(graph: &Graph, options: &Options) -> Vec<(Option<String>, String)> {
    let mut wrong = Vec::new();
    for n in &graph.nodes {
        let mut say = |why: String| wrong.push((Some(n.id.clone()), why));
        for (a, verifies) in [(&n.run_by, false), (&n.verify_by, true)] {
            let Some(a) = a else { continue };
            if let Some(name) = &a.agent {
                match options.agents.iter().find(|o| &o.name == name) {
                    None => say(format!("there is no agent `{name}`")),
                    Some(o) if !o.installed => say(format!("the agent `{name}` is not installed")),
                    Some(o) if verifies && !o.can_verify => say(format!(
                        "`{name}` cannot verify: it has no read-only mode that ignores the \
                         worktree's own settings"
                    )),
                    Some(o) => {
                        if let Some(effort) = a.effort.as_ref()
                            && !o.efforts.contains(effort)
                        {
                            say(format!("`{name}` has no effort `{effort}`"));
                        }
                    }
                }
            }
            if let Some(profile) = a.profile.as_ref()
                && !options.profiles.contains(profile)
            {
                say(format!("the project has no profile `{profile}`"));
            }
        }
    }
    wrong
}

/// `wrong` as one text: `step: why; step: why`.
pub fn describe(wrong: &[(Option<String>, String)]) -> String {
    let line = |(node, why): &(Option<String>, String)| match node {
        Some(node) => format!("{node}: {why}"),
        None => why.clone(),
    };
    wrong.iter().map(line).collect::<Vec<_>>().join("; ")
}

/// At most `max` bytes of `text`, its start or its end, saying what was cut.
pub fn cut(text: &str, max: usize, end: bool) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    if end {
        let mut at = text.len() - max;
        while !text.is_char_boundary(at) {
            at += 1;
        }
        format!(
            "[cut: the last {max} of {} bytes]\n{}",
            text.len(),
            &text[at..]
        )
    } else {
        let mut at = max;
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        format!(
            "{}\n[cut: the first {max} of {} bytes]",
            &text[..at],
            text.len()
        )
    }
}
