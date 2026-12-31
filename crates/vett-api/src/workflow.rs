//! Workflows over the wire: the graph of steps a task's work goes through, the ones people
//! save, and their runs. An agent may suggest a graph, with the agent, model and effort of
//! each step; vett checks it with [`validate`] and nothing runs until a person approves it.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// The kind of the event sent whenever a run changes; its payload is `{"run": id}`.
pub const RUN_CHANGED: &str = "workflow.run_changed";

/// The most steps of one workflow.
pub const MAX_NODES: usize = 40;
/// The most times one step may send the work back by itself.
pub const MAX_ROUNDS: u32 = 5;

/// What does a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    /// An agent's session of its own.
    #[default]
    Agent,
    /// A command vett runs; its exit code decides.
    Check,
    /// A person says to go on.
    Approval,
}

/// Which agent does a step, and how. Unset: the project's settings.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssignmentDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// A profile of the project, for what is unset here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Why this one suits the step, as whoever suggested it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// A loop: a step whose problems send the work back to an earlier one.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RedoDto {
    /// The step to go back to. It and all that came after it run again.
    pub step: String,
    /// How often, before a person is asked.
    pub times: u32,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowNodeDto {
    /// Unique in its workflow: letters, digits, `-` and `_`.
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub kind: NodeKind,
    /// What the agent is asked to do, or the person to decide.
    #[serde(default)]
    pub goal: String,
    /// The steps that must have passed before this one starts.
    #[serde(default)]
    pub needs: Vec<String>,
    /// `Agent` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_by: Option<AssignmentDto>,
    /// `Agent` only: a fresh session, never the author's, judges the result. Unset: nobody.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_by: Option<AssignmentDto>,
    /// `Agent` only: it changes files. Those that do not may run side by side.
    #[serde(default)]
    pub writes: bool,
    /// Globs of the files it is expected to change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// `Check` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// `Check` only: it waits for something elsewhere, such as CI, and takes no place in the
    /// build queue.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waits: bool,
    /// What must be true for it to count as done.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub done_when: Vec<String>,
    /// A check, or an agent that changes no files: what happens when it finds problems. Unset:
    /// a failed check fails the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redo: Option<RedoDto>,
    /// Where a person put it in the editor; unset: laid out from `needs`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<(f32, f32)>,
}

/// The steps, as people draw and agents suggest them.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphDto {
    pub nodes: Vec<WorkflowNodeDto>,
}

/// A workflow someone saved, to use for any task.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowDto {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub graph: GraphDto,
    /// RFC 3339.
    pub updated_at: String,
}

/// Body of `POST /v1/workflows` and `PUT /v1/workflows/{id}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaveWorkflowReq {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub graph: GraphDto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    /// An agent is making the graph.
    Planning,
    /// The graph waits for a person to change or approve it. Only now can it be changed.
    Draft,
    Running,
    /// Nothing goes on without a person: see the nodes that are `Waiting`.
    Waiting,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeState {
    #[default]
    Pending,
    Running,
    Verifying,
    /// For a person: an approval, a question, or a step that failed too often.
    Waiting,
    Passed,
    Failed,
    Skipped,
}

/// One try at a step.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AttemptDto {
    /// The agent's session in the daemon, to attach to while it runs.
    #[serde(default)]
    pub session: Option<String>,
    /// The verifier's session, to attach to while the step is `Verifying`.
    #[serde(default)]
    pub verifier_session: Option<String>,
    /// What the step says it did, or the end of a command's output.
    #[serde(default)]
    pub summary: String,
    /// What the verifier found wrong.
    #[serde(default)]
    pub findings: Vec<String>,
    #[serde(default)]
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct NodeRunDto {
    pub state: NodeState,
    /// Oldest first.
    #[serde(default)]
    pub attempts: Vec<AttemptDto>,
    /// Why it waits or failed.
    #[serde(default)]
    pub reason: Option<String>,
    /// How often it sent the work back, since its loop began.
    #[serde(default)]
    pub rounds: u32,
    /// A person let it pass; it did not by itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_hand: bool,
}

/// A task going through a workflow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowRunDto {
    pub id: String,
    /// The task's slug and project's name.
    pub task: String,
    pub project: String,
    /// The saved workflow it came from; none when an agent suggested it.
    #[serde(default)]
    pub workflow: Option<String>,
    pub state: RunState,
    /// Its own copy: changing the saved workflow changes no run.
    pub graph: GraphDto,
    /// By node id; one that is missing is pending.
    #[serde(default)]
    pub nodes: BTreeMap<String, NodeRunDto>,
    /// Why the agent suggested this graph.
    #[serde(default)]
    pub why: Option<String>,
    /// Why it failed or waits, and that its cost is not fully known.
    #[serde(default)]
    pub reason: Option<String>,
    /// What is known to have been spent, planning included.
    #[serde(default)]
    pub cost_usd: f64,
    /// It waits for a person once it spent this.
    #[serde(default)]
    pub cost_cap_usd: Option<f64>,
    /// It stopped at a cost cap or a restart: `Approve` goes on with it.
    #[serde(default)]
    pub held: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// Body of `POST /v1/tasks/{key}/workflow-runs`: a `Draft` from a saved workflow or a graph,
/// or with neither, `Planning`: an agent suggests one from the task's issue, pull request, CI
/// and earlier runs.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct NewRunReq {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<GraphDto>,
    /// What the person wants the suggestion to heed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wish: Option<String>,
}

/// What a step, or an agent that plans, is doing right now.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LiveDto {
    /// For how long.
    pub seconds: u64,
    /// The last line it printed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<String>,
}

impl LiveDto {
    /// `45s`, `3m 05s` or `1h 02m`.
    pub fn elapsed(&self) -> String {
        let (m, s) = (self.seconds / 60, self.seconds % 60);
        match m {
            0 => format!("{s}s"),
            1..60 => format!("{m}m {s:02}s"),
            _ => format!("{}h {:02}m", m / 60, m % 60),
        }
    }
}

/// How often a step sent the work back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentBackDto {
    /// The title of the step it goes back to.
    pub to: String,
    pub rounds: u32,
    pub times: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepProgressDto {
    pub id: String,
    pub title: String,
    pub kind: NodeKind,
    pub state: NodeState,
    /// Why it waits or failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// What an approval asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks: Option<String>,
    /// What runs once an approval is given ([`checks_after`]): each command, or the name of a
    /// script of several lines.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub then: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<LiveDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_back: Option<SentBackDto>,
    /// See [`NodeRunDto::by_hand`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_hand: bool,
}

/// The checks that run after step `id`, up to the next approval: what a person who approves it
/// lets run, whatever its text says.
pub fn checks_after<'a>(graph: &'a GraphDto, id: &'a str) -> Vec<&'a WorkflowNodeDto> {
    let mut after = std::collections::BTreeSet::from([id]);
    let mut checks = Vec::new();
    for id in levels(graph).unwrap_or_default().concat() {
        let Some(n) = graph.nodes.iter().find(|n| n.id == id) else {
            continue;
        };
        let follows = n.needs.iter().any(|need| after.contains(need.as_str()));
        if !follows || n.kind == NodeKind::Approval {
            continue;
        }
        after.insert(&n.id);
        if n.kind == NodeKind::Check && n.command.is_some() {
            checks.push(n);
        }
    }
    checks
}

/// How the newest run of a task is doing: `GET /v1/workflow-progress` lists them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunProgressDto {
    pub run: String,
    pub task: String,
    pub task_id: String,
    pub project: String,
    pub state: RunState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// See [`WorkflowRunDto::held`].
    pub held: bool,
    pub cost_usd: f64,
    /// Steps that passed or were skipped.
    pub done: usize,
    /// Each after those it needs.
    pub steps: Vec<StepProgressDto>,
    /// The agent that plans it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<LiveDto>,
}

/// Body of `POST /v1/workflow-suggestions`: an agent makes a workflow from a prompt alone, for
/// no task. The answer comes when it is done, which takes minutes; whoever stops waiting stops
/// the agent. Nothing is saved. With `graph` it improves that one instead.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SuggestReq {
    /// What the workflow is for, or what to change in `graph`.
    pub prompt: String,
    /// The agent may read this project, and names its commands. Unset: it is for any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The workflow is for this task, by slug or id: the agent reads what is known of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// The workflow so far, with what the person changed. It may be unfinished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<GraphDto>,
    /// What the person asked before, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier: Vec<String>,
}

/// A workflow an agent suggests. A check may lack its command when no project was named.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SuggestionDto {
    pub name: String,
    pub why: String,
    pub graph: GraphDto,
    /// Unset: the agent did not say.
    #[serde(default)]
    pub cost_usd: Option<f64>,
}

/// Body of `POST /v1/workflow-runs/{id}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum RunActionReq {
    /// Replaces the graph of a `Draft`.
    Edit {
        graph: GraphDto,
    },
    /// Starts a `Draft`, or goes on with a run that stopped at a cost cap or a restart: the cap
    /// is then this one, or none.
    Approve {
        /// What the steps of a `Draft` are to be instead, in the same go.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        graph: Option<GraphDto>,
        #[serde(default)]
        cost_cap_usd: Option<f64>,
    },
    Cancel,
    /// A `Waiting` or `Failed` node: go on as if it passed.
    PassNode {
        node: String,
    },
    /// Try a `Waiting` or `Failed` node again, with what the person adds.
    RetryNode {
        node: String,
        #[serde(default)]
        note: Option<String>,
    },
    SkipNode {
        node: String,
    },
}

/// Query of `GET /v1/workflow-runs`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RunsQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
}

/// An agent steps can be given to.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AgentOptionDto {
    pub name: String,
    pub title: String,
    pub installed: bool,
    /// Known names; others may work too.
    pub models: Vec<String>,
    pub efforts: Vec<String>,
    pub can_verify: bool,
}

/// `GET /v1/workflow-options`: what an [`AssignmentDto`] can name.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WorkflowOptionsDto {
    pub agents: Vec<AgentOptionDto>,
    pub profiles: Vec<String>,
}

/// What is wrong with `graph`, each with the node it is about; empty: it can run.
pub fn validate(graph: &GraphDto) -> Vec<(Option<String>, String)> {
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
        let mut say = |why: String| wrong.push((Some(n.id.clone()), why));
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
            NodeKind::Check if !command => say("the check has no command".into()),
            _ => {}
        }
        if n.kind != NodeKind::Check && n.command.is_some() {
            say("only a check has a command".into());
        }
        if n.kind != NodeKind::Agent && (n.run_by.is_some() || n.verify_by.is_some() || n.writes) {
            say("only an agent's step has an agent, a verifier or writes".into());
        }
    }
    if let Err(stuck) = levels(graph) {
        wrong.push((
            stuck.first().cloned(),
            format!("these steps wait for each other: {}", stuck.join(", ")),
        ));
    }
    wrong
}

/// All steps that come before `id`, however far.
pub fn before<'a>(graph: &'a GraphDto, id: &str) -> BTreeSet<&'a str> {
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

/// The nodes' ids in columns: each after all it needs. `Err`: the ones in or behind a circle.
/// Unknown needs are ignored.
pub fn levels(graph: &GraphDto) -> Result<Vec<Vec<String>>, Vec<String>> {
    let known: BTreeSet<&str> = graph.nodes.iter().map(|n| n.id.as_str()).collect();
    let mut left: Vec<&WorkflowNodeDto> = graph.nodes.iter().collect();
    let mut placed: BTreeSet<&str> = BTreeSet::new();
    let mut out = Vec::new();
    while !left.is_empty() {
        let free = |n: &&WorkflowNodeDto| {
            let mut needs = n.needs.iter().map(String::as_str);
            needs.all(|need| !known.contains(need) || placed.contains(need))
        };
        let (now, later): (Vec<_>, Vec<_>) = left.into_iter().partition(free);
        if now.is_empty() {
            return Err(later.iter().map(|n| n.id.clone()).collect());
        }
        placed.extend(now.iter().map(|n| n.id.as_str()));
        out.push(now.iter().map(|n| n.id.clone()).collect());
        left = later;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, needs: &[&str]) -> WorkflowNodeDto {
        WorkflowNodeDto {
            id: id.into(),
            title: id.into(),
            goal: "do it".into(),
            needs: needs.iter().map(|n| (*n).to_owned()).collect(),
            ..WorkflowNodeDto::default()
        }
    }

    #[test]
    fn steps_come_after_what_they_need() {
        let nodes = vec![
            node("d", &["b", "c"]),
            node("a", &[]),
            node("b", &["a"]),
            node("c", &["a"]),
        ];
        let graph = GraphDto { nodes };
        assert_eq!(validate(&graph), []);
        let columns = levels(&graph).unwrap();
        assert_eq!(columns, [vec!["a"], vec!["b", "c"], vec!["d"]]);
    }

    #[test]
    fn what_cannot_run_says_why() {
        let said = |nodes: Vec<WorkflowNodeDto>| {
            let wrong = validate(&GraphDto { nodes });
            wrong
                .into_iter()
                .map(|w| w.1)
                .collect::<Vec<_>>()
                .join("; ")
        };
        assert!(said(vec![]).contains("no steps"));
        assert!(
            said(vec![node("a", &["b"]), node("b", &["a"])]).contains("wait for each other: a, b")
        );
        assert!(said(vec![node("a", &["x"])]).contains("needs `x`"));
        assert!(said(vec![node("a", &[]), node("a", &[])]).contains("two steps"));
        assert!(said(vec![node("a b", &[])]).contains("valid id"));
        let mut check = node("c", &[]);
        check.kind = NodeKind::Check;
        assert!(said(vec![check.clone()]).contains("no command"));
        check.command = Some("true".into());
        check.writes = true;
        assert!(said(vec![check.clone()]).contains("only an agent's"));

        // Loops go back to an agent before them, any number of steps away.
        let back = |step: &str, times| {
            let mut last = node("c", &["b"]);
            last.redo = Some(RedoDto {
                step: step.into(),
                times,
            });
            said(vec![
                node("a", &[]),
                node("b", &["a"]),
                last,
                node("d", &["c"]),
            ])
        };
        assert_eq!(back("a", 3), "");
        assert_eq!(back("b", 1), "");
        for step in ["c", "d", "x"] {
            assert!(back(step, 3).contains("not a step before it"), "{step}");
        }
        assert!(back("a", 0).contains("1 to 5 times") && back("a", 6).contains("1 to 5"));
        check.writes = false;
        check.redo = Some(RedoDto::default());
        let mut after = node("d", &["c"]);
        after.redo = Some(RedoDto {
            step: "c".into(),
            times: 1,
        });
        assert!(said(vec![check, after.clone()]).contains("where no agent works"));
        after.writes = true;
        assert!(said(vec![after]).contains("can send work back"));
    }
}
