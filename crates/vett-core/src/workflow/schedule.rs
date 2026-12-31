//! What a run does next, and what becomes of it when a step ends or a person acts. Pure: each
//! function changes the run it is given and says what to start.

use std::collections::BTreeSet;

use super::{
    Attempt, Graph, MAX_READERS, MAX_RETRIES, Node, NodeKind, NodeState, RunState, WorkflowRun,
    before, cut, describe, validate,
};
use crate::cost::fmt_usd;
use crate::error::{CoreError, CoreResult};

/// The end of a failed command's output that its loop hands on.
const MAX_FOUND: usize = 3_000;

/// Work to start for the node it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    Author(String),
    Verifier(String),
    Check(String),
}

/// How the author of a step says it ended.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    pub summary: String,
    /// What it needs a person for; it is not done.
    pub question: Option<String>,
    /// What must change, from a step that sends work back.
    pub findings: Vec<String>,
}

/// What a verifier found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Judgement {
    pub approved: bool,
    pub findings: Vec<String>,
}

/// What a person does with a run.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Edit(Graph),
    /// `graph`: what a draft's steps are to be instead.
    Approve {
        graph: Option<Graph>,
        cost_cap_usd: Option<f64>,
    },
    Cancel,
    Pass(String),
    Retry {
        node: String,
        note: Option<String>,
    },
    Skip(String),
}

/// Steps that touch the worktree for good: one at a time, so that a check never runs on
/// half-written files and a verifier sees one author's work.
fn exclusive(n: &Node) -> bool {
    n.writes || n.kind == NodeKind::Check
}

fn active(state: NodeState) -> bool {
    matches!(state, NodeState::Running | NodeState::Verifying)
}

/// Starts the loops whose step found problems. While something still works on what a loop runs
/// again, it waits: these are returned, and none of them may start.
fn go_back(run: &mut WorkflowRun) -> BTreeSet<String> {
    let due = run.graph.nodes.iter().filter_map(|n| {
        let back = run.nodes.get(&n.id).is_some_and(|r| r.back);
        let redo = n.redo.as_ref().filter(|_| back)?;
        Some((n.id.clone(), n.title.clone(), redo.step.clone()))
    });
    let due: Vec<(String, String, String)> = due.collect();
    let within = |id: &str| {
        let before = before(&run.graph, id);
        due.iter()
            .any(|(_, _, to)| id == to || before.contains(to.as_str()))
    };
    let ids = run.graph.nodes.iter().map(|n| n.id.clone());
    let again: BTreeSet<String> = ids.filter(|id| within(id)).collect();
    if again.iter().any(|id| active(run.node_state(id))) {
        return again;
    }
    // A loop inside the one that starts over begins anew. Only what comes before a step does,
    // so that two loops cannot renew each other forever.
    let mut inner = BTreeSet::new();
    for (id, _, _) in &due {
        inner.extend(before(&run.graph, id).into_iter().map(str::to_owned));
    }
    for (id, title, to) in &due {
        let last = run.nodes.get(id).and_then(|n| n.attempts.last());
        let found = last.map(|a| a.findings.clone()).unwrap_or_default();
        let to = run.node_mut(to);
        if to.attempts.is_empty() {
            // A person passed it.
            to.attempts.push(Attempt::default());
        }
        if let Some(attempt) = to.attempts.last_mut() {
            let found = found.into_iter().map(|f| format!("{title}: {f}"));
            attempt.findings.extend(found);
        }
    }
    for id in &again {
        let due = due.iter().any(|(d, _, _)| d == id);
        let Some(node) = run.nodes.get_mut(id) else {
            continue;
        };
        if node.state == NodeState::Skipped {
            continue; // A person left it out.
        }
        node.state = NodeState::Pending;
        node.reason = None;
        node.back = false;
        node.by_hand = false;
        node.unverified = false;
        node.rejected = 0;
        if inner.contains(id) && !due {
            node.rounds = 0;
        }
    }
    BTreeSet::new()
}

/// Step `id` found problems: it sends the work back if it can. Whether it is one that does.
fn send_back(run: &mut WorkflowRun, id: &str, findings: Vec<String>) -> bool {
    let Some(redo) = run.graph.node(id).and_then(|n| n.redo.clone()) else {
        return false;
    };
    let to = run.graph.node(&redo.step).map(|n| n.title.clone());
    let left_out = run.node_state(&redo.step) == NodeState::Skipped;
    let node = run.node_mut(id);
    let said = findings.join("; ");
    if let Some(attempt) = node.attempts.last_mut() {
        attempt.findings = findings;
    }
    let to = to.unwrap_or_default();
    if left_out {
        wait(
            run,
            id,
            format!("`{to}`, to which it goes back, was skipped. It found: {said}"),
        );
    } else if node.rounds >= redo.times {
        let times = node.rounds;
        let why = format!("the work went back to `{to}` {times} times and it still finds: {said}");
        wait(run, id, why);
    } else {
        node.rounds += 1;
        node.back = true;
        node.state = NodeState::Failed;
        node.reason = Some(format!("back to `{to}`: {said}"));
    }
    true
}

/// Marks what can start now as started and returns it; `live` are the nodes something runs
/// for. Also says what state the run is in.
pub fn next(run: &mut WorkflowRun, live: &BTreeSet<String>) -> Vec<Start> {
    if !run.state.approved() || run.graph.nodes.is_empty() {
        return Vec::new();
    }
    let nodes = run.graph.nodes.clone();
    let held = go_back(run);
    let ready = |run: &WorkflowRun, n: &Node| {
        let met = |id: &String| run.node_state(id).settled();
        let pending = run.node_state(&n.id) == NodeState::Pending && !held.contains(&n.id);
        pending && n.needs.iter().all(met)
    };
    for n in nodes.iter().filter(|n| n.kind == NodeKind::Approval) {
        if ready(run, n) {
            let node = run.node_mut(&n.id);
            node.state = NodeState::Waiting;
            node.reason = Some("it waits for your approval".into());
        }
    }
    if let Some(cap) = run.cost_cap_usd
        && run.cost_usd >= cap
    {
        run.hold = Some(format!(
            "its cost cap of {} is reached: {} spent",
            fmt_cost(cap),
            fmt_cost(run.cost_usd)
        ));
    }
    let mut start = Vec::new();
    if run.hold.is_none() {
        for n in &nodes {
            if run.node_state(&n.id) == NodeState::Verifying && !live.contains(&n.id) {
                start.push(Start::Verifier(n.id.clone()));
            }
        }
        // One that was sent back goes first: what it left is still in the worktree.
        let mut pending: Vec<&Node> = nodes.iter().filter(|n| ready(run, n)).collect();
        pending.sort_by_key(|n| run.nodes.get(&n.id).is_none_or(|r| r.attempts.is_empty()));
        for n in pending {
            let busy = |alike: fn(&Node) -> bool| {
                let at_work = |o: &&Node| alike(o) && active(run.node_state(&o.id));
                nodes.iter().filter(at_work).count()
            };
            let free = if exclusive(n) {
                busy(exclusive) == 0
            } else {
                busy(|o| !exclusive(o)) < MAX_READERS
            };
            if !free {
                continue;
            }
            let node = run.node_mut(&n.id);
            node.state = NodeState::Running;
            node.reason = None;
            node.by_hand = false;
            node.unverified = false;
            node.attempts.push(Attempt::default());
            start.push(if n.kind == NodeKind::Check {
                Start::Check(n.id.clone())
            } else {
                Start::Author(n.id.clone())
            });
        }
    }
    settle(run, live, &start);
    start
}

fn fmt_cost(usd: f64) -> String {
    format!("${}", fmt_usd(crate::cost::micros(usd)))
}

/// The run's state and reason from its nodes'.
fn settle(run: &mut WorkflowRun, live: &BTreeSet<String>, started: &[Start]) {
    let state = |id: &str| run.node_state(id);
    let nodes = &run.graph.nodes;
    let at_work = |n: &Node| match state(&n.id) {
        NodeState::Running => true,
        // Held back, one to verify is not at work.
        NodeState::Verifying => {
            live.contains(&n.id) || started.contains(&Start::Verifier(n.id.clone()))
        }
        _ => false,
    };
    let why = |of: NodeState| {
        let said = nodes.iter().filter(|n| state(&n.id) == of).map(|n| {
            let reason = run.nodes.get(&n.id).and_then(|r| r.reason.as_deref());
            format!("{}: {}", n.title, reason.unwrap_or("it needs you"))
        });
        said.collect::<Vec<_>>().join("\n")
    };
    let has = |of: NodeState| nodes.iter().any(|n| state(&n.id) == of);
    let (now, reason) = if nodes.iter().all(|n| state(&n.id).settled()) {
        (RunState::Done, None)
    } else if nodes.iter().any(at_work) {
        (RunState::Running, None)
    } else if let Some(hold) = &run.hold {
        (RunState::Waiting, Some(hold.clone()))
    } else if has(NodeState::Waiting) {
        (RunState::Waiting, Some(why(NodeState::Waiting)))
    } else {
        (RunState::Failed, Some(why(NodeState::Failed)))
    };
    let unknown = run.cost_unknown.then(|| {
        "What it cost is not fully known: an agent did not say, so the total is too low.".to_owned()
    });
    let parts: Vec<String> = [reason, unknown].into_iter().flatten().collect();
    run.reason = (!parts.is_empty()).then(|| parts.join("\n"));
    run.state = now;
}

fn wait(run: &mut WorkflowRun, id: &str, reason: String) {
    let node = run.node_mut(id);
    node.state = NodeState::Waiting;
    node.reason = Some(reason);
}

/// The author of `id` ended.
pub fn authored(run: &mut WorkflowRun, id: &str, end: Result<Report, String>) {
    if run.node_state(id) != NodeState::Running {
        return;
    }
    let verify = run.graph.node(id).is_some_and(|n| n.verify_by.is_some());
    match end {
        Ok(report) => {
            if let Some(attempt) = run.node_mut(id).attempts.last_mut() {
                attempt.summary = report.summary;
            }
            if report.question.is_none()
                && !report.findings.is_empty()
                && send_back(run, id, report.findings)
            {
                return;
            }
            let node = run.node_mut(id);
            node.reason = None;
            match report.question {
                Some(question) => wait(run, id, question),
                None if verify => node.state = NodeState::Verifying,
                None => node.state = NodeState::Passed,
            }
        }
        Err(why) => wait(run, id, why),
    }
}

/// The verifier of `id` ended.
pub fn verified(run: &mut WorkflowRun, id: &str, end: Result<Judgement, String>) {
    if run.node_state(id) != NodeState::Verifying {
        return;
    }
    let node = run.node_mut(id);
    match end {
        Ok(j) if j.approved => {
            node.state = NodeState::Passed;
            node.reason = None;
        }
        Ok(j) => {
            let findings = if j.findings.is_empty() {
                vec!["the verifier rejected it without saying why".to_owned()]
            } else {
                j.findings
            };
            node.rejected += 1;
            let times = node.rejected;
            if let Some(attempt) = node.attempts.last_mut() {
                attempt.findings.clone_from(&findings);
            }
            if times > MAX_RETRIES {
                let said = findings.join("; ");
                wait(run, id, format!("rejected {times} times, last for: {said}"));
            } else {
                node.state = NodeState::Pending;
            }
        }
        Err(why) => {
            node.unverified = true;
            wait(run, id, format!("it could not be verified: {why}"));
        }
    }
}

/// The command of `id` ended: whether it succeeded, the end of its output, and why not.
pub fn checked(run: &mut WorkflowRun, id: &str, end: Result<String, (String, String)>) {
    if run.node_state(id) != NodeState::Running {
        return;
    }
    let node = run.node_mut(id);
    let (output, why) = match end {
        Ok(output) => (output, None),
        Err((output, why)) => (output, Some(why)),
    };
    node.reason.clone_from(&why);
    if let Some(attempt) = node.attempts.last_mut() {
        attempt.summary.clone_from(&output);
    }
    let Some(why) = why else {
        node.state = NodeState::Passed;
        return;
    };
    node.state = NodeState::Failed;
    let found = format!("{why}\n{}", cut(output.trim_end(), MAX_FOUND, true));
    send_back(run, id, vec![found.trim_end().to_owned()]);
}

/// The command of `id` could not be run at all. Doing the work again would not help.
pub fn unchecked(run: &mut WorkflowRun, id: &str, why: String) {
    if run.node_state(id) == NodeState::Running {
        let node = run.node_mut(id);
        node.state = NodeState::Failed;
        node.reason = Some(why);
    }
}

/// The daemon that ran it is gone. Nothing is run again without a person. Whether `run`
/// changed.
pub fn interrupted(run: &mut WorkflowRun) -> bool {
    let was = run.clone();
    match run.state {
        RunState::Planning => {
            run.state = RunState::Failed;
            run.reason = Some("vett's daemon stopped while an agent planned it".into());
        }
        RunState::Running | RunState::Waiting => {
            let ids: Vec<String> = run.nodes.keys().cloned().collect();
            for id in ids {
                match run.node_state(&id) {
                    NodeState::Running => wait(
                        run,
                        &id,
                        "vett's daemon stopped while it ran, which ended it; what it did so far \
                         is in the worktree"
                            .into(),
                    ),
                    NodeState::Verifying => {
                        run.node_mut(&id).unverified = true;
                        let why = "it is done, but vett's daemon stopped before it was verified";
                        wait(run, &id, why.into());
                    }
                    _ => {}
                }
            }
            // Nor does the rest go on alone.
            if !run.nodes.values().any(|n| n.state == NodeState::Waiting) && run.hold.is_none() {
                run.hold = Some("vett's daemon restarted: approve it to go on".into());
            }
            settle(run, &BTreeSet::new(), &[]);
        }
        _ => {}
    }
    *run != was
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::Invalid {
        message: message.into(),
        hint: None,
    }
}

fn refused(run: &WorkflowRun, what: &str) -> CoreError {
    CoreError::Conflict {
        message: format!("cannot {what}: the run is {}", run.state.as_str()),
        hint: None,
    }
}

/// Applies what a person does. [`next`] says what follows from it.
pub fn act(run: &mut WorkflowRun, action: Action) -> CoreResult<()> {
    match action {
        Action::Edit(graph) => {
            if run.state != RunState::Draft {
                return Err(refused(run, "change the steps"));
            }
            check(&graph)?;
            run.graph = graph;
        }
        Action::Approve {
            graph,
            cost_cap_usd,
        } => {
            if run.state != RunState::Draft && !(run.state.approved() && run.hold.is_some()) {
                return Err(refused(run, "approve it"));
            }
            if let Some(cap) = cost_cap_usd
                && !(cap.is_finite() && cap > 0.0)
            {
                return Err(invalid("the cost cap must be more than $0"));
            }
            if let Some(graph) = graph {
                act(run, Action::Edit(graph))?;
            }
            check(&run.graph)?;
            run.cost_cap_usd = cost_cap_usd;
            run.hold = None;
            run.state = RunState::Running;
        }
        Action::Cancel => {
            if matches!(run.state, RunState::Done | RunState::Cancelled) {
                return Err(refused(run, "cancel it"));
            }
            run.state = RunState::Cancelled;
            run.reason = Some("cancelled".into());
            for node in run.nodes.values_mut().filter(|n| active(n.state)) {
                node.state = NodeState::Failed;
                node.reason = Some("cancelled while it ran".into());
            }
        }
        Action::Pass(id) => {
            stopped(run, &id, "pass", false)?;
            settle_node(run, &id, NodeState::Passed);
            let approval = |n: &Node| n.kind == NodeKind::Approval;
            run.node_mut(&id).by_hand = !run.graph.node(&id).is_some_and(approval);
        }
        Action::Skip(id) => {
            stopped(run, &id, "skip", true)?;
            settle_node(run, &id, NodeState::Skipped);
        }
        Action::Retry { node: id, note } => {
            stopped(run, &id, "retry", false)?;
            if run
                .graph
                .node(&id)
                .is_some_and(|n| n.kind == NodeKind::Approval)
            {
                return Err(invalid(format!("`{id}` is an approval: pass or skip it")));
            }
            let answer = note.filter(|n| !n.trim().is_empty());
            let node = run.node_mut(&id);
            node.state = if node.unverified && answer.is_none() {
                NodeState::Verifying
            } else {
                NodeState::Pending
            };
            node.reason = None;
            node.rejected = 0;
            node.rounds = 0;
            node.back = false;
            node.note = answer;
        }
    }
    Ok(())
}

fn settle_node(run: &mut WorkflowRun, id: &str, state: NodeState) {
    let node = run.node_mut(id);
    node.state = state;
    node.reason = None;
    node.back = false;
}

/// Refuses a graph that cannot run.
pub fn check(graph: &Graph) -> CoreResult<()> {
    let wrong = validate(graph);
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(invalid(describe(&wrong)))
    }
}

/// Refuses unless `id` is a step nothing runs for, and which waits, failed or (with
/// `pending`) has not started.
fn stopped(run: &WorkflowRun, id: &str, what: &str, pending: bool) -> CoreResult<()> {
    if !run.state.approved() {
        return Err(refused(run, &format!("{what} a step")));
    }
    if run.graph.node(id).is_none() {
        return Err(CoreError::NotFound {
            what: format!("step `{id}`"),
        });
    }
    match run.node_state(id) {
        NodeState::Waiting | NodeState::Failed => Ok(()),
        NodeState::Pending if pending => Ok(()),
        _ => Err(CoreError::Conflict {
            message: format!("cannot {what} `{id}`: it neither waits for you nor failed"),
            hint: None,
        }),
    }
}
