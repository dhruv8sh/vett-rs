//! `vett workflow`: saved workflows, and tasks going through them.

use std::io::Read;
use std::path::PathBuf;

use clap::Subcommand;
use vett_api::workflow::{
    AssignmentDto, GraphDto, NewRunReq, NodeKind, NodeState, RunActionReq, RunState, RunsQuery,
    SaveWorkflowReq, SuggestReq, WorkflowDto, WorkflowRunDto, levels,
};
use vett_api::{ErrorBody, ErrorCode};

use super::CmdResult;
use crate::ctx::Ctx;
use crate::output;

#[derive(Debug, Subcommand)]
pub enum WorkflowCommand {
    /// List the saved workflows
    List,
    /// Show a saved workflow and its steps
    Show {
        /// Its name or id
        workflow: String,
    },
    /// Save a workflow from a JSON file, or the steps of a run
    Save {
        name: String,
        /// The steps as JSON (`{"nodes": [...]}`, or what `show --json` prints); `-`: stdin
        #[arg(long, required_unless_present = "from")]
        file: Option<PathBuf>,
        /// Take the steps of this run (its id, or a task: its newest run)
        #[arg(long, value_name = "RUN", conflicts_with = "file")]
        from: Option<String>,
        #[arg(long)]
        description: Option<String>,
        /// Replace the workflow of this name
        #[arg(long)]
        replace: bool,
    },
    /// Have an agent make a workflow from a prompt, for no task in particular
    ///
    /// It takes minutes. The steps are printed, and only kept with --save. For one task, use
    /// `run` with --wish.
    Suggest {
        /// What the workflow is for, e.g. "fix bugs: a failing test first, then review"
        prompt: String,
        /// A project the agent may read, whose commands it then names
        #[arg(long)]
        project: Option<String>,
        /// Improve this saved workflow, by name or id, as the prompt says
        #[arg(long, value_name = "WORKFLOW")]
        from: Option<String>,
        /// Save it under this name; with --from, its own name replaces it
        #[arg(long, value_name = "NAME")]
        save: Option<String>,
    },
    /// Delete a saved workflow; its runs stay
    Delete {
        /// Its name or id
        workflow: String,
    },
    /// Make a run for a task: from a saved workflow, else an agent suggests the steps
    ///
    /// It is a draft: look at it with `status` and start it with `approve`.
    Run {
        /// The task's name or id
        task: String,
        /// The saved workflow (name or id) to use
        #[arg(long)]
        workflow: Option<String>,
        /// What the suggestion should heed
        #[arg(long, conflicts_with = "workflow")]
        wish: Option<String>,
        /// The task's project, when several have a task of this name
        #[arg(long)]
        project: Option<String>,
    },
    /// Show a run and its steps, or list all runs
    Status {
        /// The run's id, or a task: its newest run
        run: Option<String>,
    },
    /// Start a draft, or go on with a run that stopped at its cost cap or a restart
    Approve {
        /// The run's id, or a task: its newest run
        run: String,
        /// Start nothing new once this much is spent, planning included
        #[arg(long, value_name = "USD")]
        cap: Option<f64>,
    },
    /// Stop a run and the agents it runs
    Cancel {
        /// The run's id, or a task: its newest run
        run: String,
    },
    /// Try a step again that waits or failed
    Retry {
        /// The run's id, or a task: its newest run
        run: String,
        step: String,
        /// The answer to its question, or what to do differently
        #[arg(long)]
        note: Option<String>,
    },
    /// Go on as if a step that waits or failed had passed
    Pass {
        /// The run's id, or a task: its newest run
        run: String,
        step: String,
    },
    /// Leave a step out
    Skip {
        /// The run's id, or a task: its newest run
        run: String,
        step: String,
    },
}

async fn suggest(
    ctx: &Ctx,
    mut req: SuggestReq,
    name: Option<String>,
    from: Option<String>,
) -> CmdResult {
    let from = match from {
        Some(key) => Some(find(ctx, &key).await?),
        None => None,
    };
    req.graph = from.as_ref().map(|w| w.graph.clone());
    let found = ctx.client.suggest_workflow(&req).await?;
    if let Some(name) = name {
        let same = from.filter(|w| w.name == name);
        // What it says it changed does not say what the workflow is for.
        let (why, replace) = match same {
            Some(w) => (w.description, true),
            None => (found.why, false),
        };
        return save(ctx, name, found.graph, Some(why), replace).await;
    }
    if ctx.json {
        output::print_json(&found);
    } else {
        out!("{}", found.name);
        out!("{}", found.why);
        out!("{}", steps(&found.graph, None));
        out!("Not saved: --save <name> does, or `vett workflow save --file` for --json.");
    }
    Ok(())
}

pub async fn run(ctx: &Ctx, command: WorkflowCommand) -> CmdResult {
    let act = async |run: &str, action: RunActionReq| -> CmdResult {
        let run = find_run(ctx, run).await?;
        let now = ctx.client.act_on_workflow_run(&run.id, &action).await?;
        print_run(ctx, &now);
        Ok(())
    };
    match command {
        WorkflowCommand::List => list(ctx).await,
        WorkflowCommand::Show { workflow } => {
            let found = find(ctx, &workflow).await?;
            print_workflow(ctx, &found);
            Ok(())
        }
        WorkflowCommand::Save {
            name,
            file,
            from,
            description,
            replace,
        } => {
            let graph = match (file, from) {
                (Some(file), _) => read_graph(&file)?,
                (None, from) => find_run(ctx, &from.unwrap_or_default()).await?.graph,
            };
            save(ctx, name, graph, description, replace).await
        }
        WorkflowCommand::Suggest {
            prompt,
            project,
            from,
            save: name,
        } => {
            let req = SuggestReq {
                prompt,
                project,
                ..SuggestReq::default()
            };
            suggest(ctx, req, name, from).await
        }
        WorkflowCommand::Delete { workflow } => {
            let found = find(ctx, &workflow).await?;
            let gone = ctx.client.delete_workflow(&found.id).await?;
            if ctx.json {
                output::print_json(&gone);
            } else {
                out!("Deleted {}", gone.name);
            }
            Ok(())
        }
        WorkflowCommand::Run {
            task,
            workflow,
            wish,
            project,
        } => {
            let workflow = match workflow {
                Some(w) => Some(find(ctx, &w).await?.id),
                None => None,
            };
            let req = NewRunReq {
                workflow,
                graph: None,
                wish,
            };
            let run = ctx.client.new_workflow_run(&task, project, &req).await?;
            print_run(ctx, &run);
            Ok(())
        }
        WorkflowCommand::Status { run: Some(run) } => {
            let run = find_run(ctx, &run).await?;
            print_run(ctx, &run);
            if !ctx.json && matches!(run.state, RunState::Planning | RunState::Running) {
                print_live(ctx, &run.id).await?;
            }
            Ok(())
        }
        WorkflowCommand::Status { run: None } => list_runs(ctx).await,
        WorkflowCommand::Approve { run, cap } => {
            act(
                &run,
                RunActionReq::Approve {
                    graph: None,
                    cost_cap_usd: cap,
                },
            )
            .await
        }
        WorkflowCommand::Cancel { run } => act(&run, RunActionReq::Cancel).await,
        WorkflowCommand::Retry { run, step, note } => {
            act(&run, RunActionReq::RetryNode { node: step, note }).await
        }
        WorkflowCommand::Pass { run, step } => {
            act(&run, RunActionReq::PassNode { node: step }).await
        }
        WorkflowCommand::Skip { run, step } => {
            act(&run, RunActionReq::SkipNode { node: step }).await
        }
    }
}

async fn find(ctx: &Ctx, key: &str) -> Result<WorkflowDto, ErrorBody> {
    let all = ctx.client.workflows().await?;
    let found = all.into_iter().find(|w| w.id == key || w.name == key);
    found.ok_or_else(|| {
        ErrorBody::new(ErrorCode::NotFound, format!("no workflow `{key}`"))
            .with_hint("`vett workflow list` names them")
    })
}

/// The run with this id, else the newest of the task called so.
async fn find_run(ctx: &Ctx, key: &str) -> Result<WorkflowRunDto, ErrorBody> {
    let runs = ctx.client.workflow_runs(&RunsQuery::default()).await?;
    let mut runs = runs.into_iter();
    let found = runs.find(|r| r.id == key || r.task == key);
    found.ok_or_else(|| {
        ErrorBody::new(ErrorCode::NotFound, format!("no workflow run `{key}`"))
            .with_hint("`vett workflow status` lists them")
    })
}

/// The steps in `file`: a graph, or a workflow or run that has one.
fn read_graph(file: &std::path::Path) -> Result<GraphDto, ErrorBody> {
    let usage = |e: &dyn std::fmt::Display| {
        ErrorBody::new(ErrorCode::Usage, format!("{}: {e}", file.display()))
    };
    let text = if file.as_os_str() == "-" {
        let mut text = String::new();
        let read = std::io::stdin().read_to_string(&mut text);
        read.map(|_| text)
    } else {
        std::fs::read_to_string(file)
    };
    let mut json: serde_json::Value =
        serde_json::from_str(&text.map_err(|e| usage(&e))?).map_err(|e| usage(&e))?;
    if let Some(graph) = json.get_mut("graph") {
        json = graph.take();
    }
    serde_json::from_value(json).map_err(|e| usage(&e))
}

async fn save(
    ctx: &Ctx,
    name: String,
    graph: GraphDto,
    description: Option<String>,
    replace: bool,
) -> CmdResult {
    let all = ctx.client.workflows().await?;
    let old = all.into_iter().find(|w| w.name == name);
    if old.is_some() && !replace {
        let taken = format!("there already is a workflow called `{name}`");
        return Err(ErrorBody::new(ErrorCode::Conflict, taken)
            .with_hint("--replace saves this one in its place"));
    }
    let was = old.as_ref().map(|w| w.description.clone());
    let req = SaveWorkflowReq {
        name,
        description: description.or(was).unwrap_or_default(),
        graph,
    };
    let saved = match old {
        Some(old) => ctx.client.save_workflow(&old.id, &req).await?,
        None => ctx.client.create_workflow(&req).await?,
    };
    if ctx.json {
        output::print_json(&saved);
    } else {
        out!("Saved {} ({})", saved.name, saved.id);
    }
    Ok(())
}

async fn list(ctx: &Ctx) -> CmdResult {
    let all = ctx.client.workflows().await?;
    if ctx.json {
        output::print_json(&all);
    } else if all.is_empty() {
        out!("No saved workflows.");
    } else {
        let mut t = output::table(&["NAME", "STEPS", "DESCRIPTION", "ID"]);
        for w in all {
            let steps = w.graph.nodes.len().to_string();
            t.add_row([w.name, steps, w.description, w.id]);
        }
        out!("{t}");
    }
    Ok(())
}

async fn list_runs(ctx: &Ctx) -> CmdResult {
    let runs = ctx.client.workflow_runs(&RunsQuery::default()).await?;
    if ctx.json {
        output::print_json(&runs);
    } else if runs.is_empty() {
        out!("No workflow runs.");
    } else {
        let mut t = output::table(&["TASK", "PROJECT", "STATE", "STEPS", "COST", "ID"]);
        for r in runs {
            let state = run_state(r.state).to_owned();
            let settled = |n: &&vett_api::workflow::NodeRunDto| {
                matches!(n.state, NodeState::Passed | NodeState::Skipped)
            };
            let done = r.nodes.values().filter(settled).count();
            let steps = format!("{done}/{}", r.graph.nodes.len());
            let cost = format!("${:.2}", r.cost_usd);
            t.add_row([r.task, r.project, state, steps, cost, r.id]);
        }
        out!("{t}");
    }
    Ok(())
}

fn run_state(s: RunState) -> &'static str {
    match s {
        RunState::Planning => "planning",
        RunState::Draft => "draft",
        RunState::Running => "running",
        RunState::Waiting => "waiting for you",
        RunState::Done => "done",
        RunState::Failed => "failed",
        RunState::Cancelled => "cancelled",
    }
}

fn node_state(s: NodeState) -> &'static str {
    match s {
        NodeState::Pending => "pending",
        NodeState::Running => "running",
        NodeState::Verifying => "verifying",
        NodeState::Waiting => "waiting for you",
        NodeState::Passed => "passed",
        NodeState::Failed => "failed",
        NodeState::Skipped => "skipped",
    }
}

fn by(a: Option<&AssignmentDto>, unset: &str) -> String {
    let Some(a) = a else {
        return unset.to_owned();
    };
    let profile = a.profile.as_ref().map(|p| format!("profile {p}"));
    let parts = [a.agent.clone(), a.model.clone(), a.effort.clone(), profile];
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    if parts.is_empty() {
        "as set".into()
    } else {
        parts.join(" ")
    }
}

/// The steps in the order they can run, with how each is doing in `run`.
fn steps(graph: &GraphDto, run: Option<&WorkflowRunDto>) -> String {
    let mut t = output::table(&[
        "STEP",
        "STATE",
        "TITLE",
        "BY",
        "VERIFIED BY",
        "NEEDS",
        "GOES BACK",
    ]);
    let order = levels(graph).unwrap_or_default().concat();
    for id in order {
        let Some(n) = graph.nodes.iter().find(|n| n.id == id) else {
            continue;
        };
        let state = match run {
            Some(run) => match run.nodes.get(&id) {
                Some(n) if n.by_hand => "passed by you",
                n => node_state(n.map(|n| n.state).unwrap_or_default()),
            },
            None => "",
        };
        let (who, verifier) = match n.kind {
            NodeKind::Agent => (
                by(n.run_by.as_ref(), "as set"),
                by(n.verify_by.as_ref(), "-"),
            ),
            NodeKind::Check => (n.command.clone().unwrap_or_default(), "-".into()),
            NodeKind::Approval => ("you".into(), "-".into()),
        };
        let needs = n.needs.join(", ");
        let back = n.redo.as_ref().map(|r| {
            let so_far = run
                .and_then(|run| run.nodes.get(&id))
                .map_or(0, |n| n.rounds);
            format!("to {}, {so_far} of {}", r.step, r.times)
        });
        let back = back.unwrap_or_default();
        let title = n.title.clone();
        t.add_row([id, state.into(), title, who, verifier, needs, back]);
    }
    t.to_string()
}

fn print_workflow(ctx: &Ctx, w: &WorkflowDto) {
    if ctx.json {
        output::print_json(w);
        return;
    }
    out!("{} ({})", w.name, w.id);
    if !w.description.is_empty() {
        out!("{}", w.description);
    }
    out!("{}", steps(&w.graph, None));
}

/// What its steps are doing right now.
async fn print_live(ctx: &Ctx, run: &str) -> CmdResult {
    let all = ctx.client.workflow_progress().await?;
    let Some(r) = all.iter().find(|r| r.run == run) else {
        return Ok(());
    };
    let steps = r
        .steps
        .iter()
        .filter_map(|s| Some((&s.title[..], s.live.as_ref()?)));
    let planner = r.live.iter().map(|l| ("The plan", l));
    for (title, live) in planner.chain(steps) {
        let latest = live.latest.as_deref().unwrap_or("just started");
        out!("{title}, {}: {latest}", live.elapsed());
    }
    Ok(())
}

fn print_run(ctx: &Ctx, r: &WorkflowRunDto) {
    if ctx.json {
        output::print_json(r);
        return;
    }
    let cap = r.cost_cap_usd.map(|c| format!(" of ${c:.2}"));
    let (state, cap) = (run_state(r.state), cap.unwrap_or_default());
    out!("{}: {state}, ${:.2}{cap} spent", r.task, r.cost_usd);
    out!("run {}", r.id);
    if let Some(why) = &r.why {
        out!("{why}");
    }
    if !r.graph.nodes.is_empty() {
        out!("{}", steps(&r.graph, Some(r)));
    }
    if let Some(reason) = &r.reason {
        out!("{reason}");
    }
    match r.state {
        RunState::Planning => {
            out!(
                "An agent suggests the steps; `vett workflow status {}` shows them.",
                r.id
            );
        }
        RunState::Draft => out!("Nothing runs before `vett workflow approve {}`.", r.id),
        _ => {}
    }
}
