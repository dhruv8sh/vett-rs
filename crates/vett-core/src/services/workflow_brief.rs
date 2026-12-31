//! What a planner is told about a task: its issue, pull request, CI, earlier runs and branch.
//! What cannot be read is said to be missing; it does not stop the planning.

use std::fmt::Write as _;
use std::sync::Arc;

use crate::error::CoreResult;
use crate::ports::{Forge, Vcs, WorkflowStore};
use crate::project::Project;
use crate::services::ci::CiService;
use crate::services::forge_query::Scope;
use crate::services::tasks::TaskService;
use crate::task::Task;
use crate::workflow::plan::{About, Brief};
use crate::workflow::{NodeState, WorkflowRun, cut};

/// The most of each part, in bytes.
const ISSUE: usize = 30_000;
const PULL_REQUEST: usize = 30_000;
const LOG: usize = 6_000;
const EARLIER: usize = 12_000;
const BRANCH: usize = 8_000;
/// Failed jobs whose logs are read, and earlier runs told of.
const JOBS: usize = 3;
const RUNS: usize = 3;

pub(super) struct Sources<'a> {
    pub tasks: &'a TaskService,
    pub ci: &'a CiService,
    pub forge: &'a Arc<dyn Forge>,
    pub vcs: &'a Arc<dyn Vcs>,
    pub store: &'a Arc<dyn WorkflowStore>,
}

impl Sources<'_> {
    pub async fn brief(&self, project: &Project, task: &Task, wish: Option<String>) -> Brief {
        let mut data = vec![
            ("task_title".to_owned(), task.name.clone()),
            ("branch".to_owned(), task.branch.clone()),
        ];
        let mut add = |name: &str, max: usize, end: bool, text: CoreResult<Option<String>>| {
            let text = match text {
                Ok(None) => return,
                Ok(Some(text)) => cut(&text, max, end),
                Err(e) => format!("could not be read: {e}"),
            };
            data.push((name.to_owned(), text));
        };
        add("issue", ISSUE, false, self.tasks.issue_context(task).await);
        add(
            "pull_request",
            PULL_REQUEST,
            false,
            self.pr(project, task).await,
        );
        // Its logs are cut one by one.
        add("ci", usize::MAX, false, self.ci(project, task).await);
        add(
            "changes_so_far",
            BRANCH,
            false,
            self.branch(project, task).await,
        );
        add("earlier_runs", EARLIER, false, self.earlier(task).await);
        Brief {
            about: About::Task(task.slug.clone()),
            wish,
            data,
            ..Brief::default()
        }
    }

    async fn pr(&self, project: &Project, task: &Task) -> CoreResult<Option<String>> {
        let Some(number) = task.pr_number else {
            return Ok(None);
        };
        let repo = project.require_repo()?;
        let (info, comments, feedback) = futures::join!(
            self.forge.pull_info(repo, number),
            self.forge.issue_comments(repo, number),
            self.forge.pr_feedback(repo, number),
        );
        let info = info?;
        let mut text = format!("#{number} {} (into {})\n", info.title, info.base_ref);
        match feedback {
            Ok(feedback) => {
                for r in &feedback.reviews {
                    let _ = write!(
                        text,
                        "\nReview by {} ({}):\n{}\n",
                        r.author, r.state, r.body
                    );
                }
                for t in &feedback.unresolved {
                    let line = t.line.map(|l| format!(":{l}")).unwrap_or_default();
                    let _ = writeln!(text, "\nUnresolved, on {}{line}:", t.path);
                    for c in &t.comments {
                        let _ = writeln!(text, "{}: {}", c.author, c.body);
                    }
                }
                if feedback.more {
                    text.push_str("\n[more reviews or threads were left out]\n");
                }
            }
            Err(e) => {
                let _ = writeln!(text, "\nIts reviews could not be read: {e}");
            }
        }
        for c in comments? {
            let _ = write!(text, "\nComment by {}:\n{}\n", c.author, c.body);
        }
        Ok(Some(text))
    }

    async fn ci(&self, project: &Project, task: &Task) -> CoreResult<Option<String>> {
        if project.repo.is_none() {
            return Ok(None);
        }
        let repo = project.require_repo()?;
        let listing = self
            .ci
            .runs(Scope::Project(project.clone()), 40, false)
            .await?;
        // Newest first: the first of each workflow is how it stands.
        let mut latest: Vec<&crate::ci::WorkflowRun> = Vec::new();
        for run in &listing.items {
            let ours = run.branch.as_deref() == Some(&task.branch)
                || (run.pr.is_some() && run.pr == task.pr_number);
            if ours && !latest.iter().any(|r| r.workflow == run.workflow) {
                latest.push(run);
            }
        }
        if latest.is_empty() {
            return Ok(None);
        }
        let mut text = String::new();
        for r in &latest {
            let how = r.conclusion.as_deref().unwrap_or(&r.status);
            let _ = writeln!(text, "{}: {how} (commit {})", r.workflow, r.head_sha);
        }
        let mut read = 0;
        for run in latest.iter().filter(|r| r.failed()) {
            for job in self.ci.jobs(repo, run.id, false).await? {
                if !job.failed() {
                    continue;
                }
                read += 1;
                if read > JOBS {
                    let _ = writeln!(text, "\nAlso failed: {} (log left out)", job.name);
                    continue;
                }
                let _ = writeln!(text, "\nEnd of the log of the failed job {}:", job.name);
                match self.ci.log(repo, job.id, LOG).await {
                    Ok(log) => {
                        if log.truncated {
                            text.push_str("[cut: only its end]\n");
                        }
                        text.push_str(&log.text);
                    }
                    Err(e) => {
                        let _ = write!(text, "could not be read: {e}");
                    }
                }
                text.push('\n');
            }
        }
        Ok(Some(text))
    }

    async fn branch(&self, project: &Project, task: &Task) -> CoreResult<Option<String>> {
        let Some(repo) = &project.repo else {
            return Ok(None);
        };
        let c = self
            .vcs
            .compare(&project.root, repo, &task.base, &task.branch, 0)
            .await?;
        let dirty = self.vcs.is_dirty(&task.worktree).await?;
        if c.stat.is_empty() && !dirty {
            return Ok(Some("nothing yet".into()));
        }
        let mut text = format!("{} commits ahead of {}\n{}\n", c.ahead, task.base, c.stat);
        if dirty {
            text.push_str("The worktree also has uncommitted changes.\n");
        }
        Ok(Some(text))
    }

    async fn earlier(&self, task: &Task) -> CoreResult<Option<String>> {
        let runs = self.store.list_runs(None, Some(task.id)).await?;
        let told = runs.iter().filter(|r| !r.nodes.is_empty()).take(RUNS);
        let told: Vec<String> = told.map(tell).collect();
        Ok((!told.is_empty()).then(|| told.join("\n")))
    }
}

/// A run in words: what each step did, what failed and what a person decided.
fn tell(run: &WorkflowRun) -> String {
    let mut text = format!("Run of {}: {}\n", run.created_at, run.state.as_str());
    for n in &run.graph.nodes {
        let Some(r) = run.nodes.get(&n.id) else {
            continue;
        };
        let state = match r.state {
            NodeState::Passed => "passed",
            NodeState::Failed => "failed",
            NodeState::Skipped => "skipped by a person",
            _ => "not finished",
        };
        let _ = writeln!(text, "- {}: {state}", n.title);
        if let Some(why) = &r.reason {
            let _ = writeln!(text, "  reason: {}", cut(why, 1000, false));
        }
        if let Some(note) = &r.note {
            let _ = writeln!(text, "  a person said: {}", cut(note, 1000, false));
        }
        if let Some(a) = r.attempts.last() {
            if !a.summary.is_empty() {
                let _ = writeln!(text, "  said: {}", cut(&a.summary, 1500, true));
            }
            for f in &a.findings {
                let _ = writeln!(text, "  found wrong: {}", cut(f, 500, false));
            }
        }
    }
    text
}
