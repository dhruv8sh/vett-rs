use std::path::PathBuf;

use uuid::Uuid;
use vett_core::Timestamp;
use vett_core::forge::{Issue, ItemState, PullRequest};
use vett_core::ids::ProjectId;
use vett_core::project::{Project, RepoSlug};
use vett_core::project_view::{ContentKind, ProjectEntry, ProjectView, ViewLayout};
use vett_core::vcs::{RepoInfo, WorktreeEntry};

pub fn ts(s: &str) -> Timestamp {
    s.parse().expect("valid RFC 3339 timestamp")
}

pub fn slug(s: &str) -> RepoSlug {
    s.parse().expect("owner/name")
}

/// A successful push run of workflow `CI` on `main`, created at `created`.
pub fn workflow_run(repo: &str, id: u64, created: &str) -> vett_core::ci::WorkflowRun {
    vett_core::ci::WorkflowRun {
        repo: slug(repo),
        id,
        workflow: "CI".to_string(),
        title: format!("Run {id}"),
        branch: Some("main".to_string()),
        event: "push".to_string(),
        head_sha: "0123456789abcdef".to_string(),
        status: "completed".to_string(),
        conclusion: Some("success".to_string()),
        attempt: 1,
        pr: None,
        url: format!("https://github.com/{repo}/actions/runs/{id}"),
        created_at: ts(created),
        started_at: ts(created),
        updated_at: ts(created),
    }
}

pub fn pr(repo: &str, number: u64, author: &str, state: ItemState, updated: &str) -> PullRequest {
    PullRequest {
        repo: slug(repo),
        number,
        title: format!("PR {number}"),
        author: author.to_string(),
        state,
        is_draft: false,
        url: format!("https://github.com/{repo}/pull/{number}"),
        head_ref: format!("branch-{number}"),
        cross_repository: false,
        base_ref: "main".to_string(),
        milestone: None,
        labels: Vec::new(),
        updated_at: ts(updated),
        board_status: None,
        reviews: vett_core::forge::PrReviews::default(),
        mergeable: vett_core::forge::MergeState::Unknown,
        ci_status: None,
        unresolved_threads: None,
    }
}

pub fn issue(
    repo: &str,
    number: u64,
    assignees: &[&str],
    state: ItemState,
    updated: &str,
) -> Issue {
    Issue {
        repo: slug(repo),
        number,
        title: format!("Issue {number}"),
        author: "reporter".to_string(),
        assignees: assignees.iter().map(ToString::to_string).collect(),
        state,
        labels: Vec::new(),
        milestone: None,
        url: format!("https://github.com/{repo}/issues/{number}"),
        updated_at: ts(updated),
        board_status: None,
        parent: None,
        blocked_by: Vec::new(),
    }
}

pub fn repo_info(root: &str, repo: Option<&str>) -> RepoInfo {
    RepoInfo {
        root: PathBuf::from(root),
        repo: repo.map(slug),
        default_branch: "main".to_string(),
    }
}

pub fn project(n: u128, name: &str, root: &str, repo: &str) -> Project {
    Project {
        id: ProjectId(Uuid::from_u128(n)),
        name: name.to_string(),
        root: PathBuf::from(root),
        repo: (!repo.is_empty()).then(|| slug(repo)),
        default_branch: "main".to_string(),
        registered_at: ts("2026-11-01T00:00:00Z"),
    }
}

pub fn worktree(path: &str, branch: Option<&str>) -> WorktreeEntry {
    WorktreeEntry {
        path: PathBuf::from(path),
        branch: branch.map(ToString::to_string),
        head: "0123456789abcdef0123456789abcdef01234567".to_string(),
        detached: branch.is_none(),
        bare: false,
    }
}

pub fn task(n: u128, project: &Project, slug: &str) -> vett_core::task::Task {
    use vett_core::task::{Task, TaskKind, TaskStatus};
    Task {
        id: vett_core::ids::TaskId(Uuid::from_u128(n)),
        project: project.id,
        name: slug.replace('-', " "),
        slug: slug.to_string(),
        kind: TaskKind::Dev,
        owner: None,
        branch: format!("vett/{slug}"),
        base: "main".to_string(),
        worktree: PathBuf::from(format!("/data/worktrees/{}/{slug}", project.name)),
        owned_paths: Vec::new(),
        status: TaskStatus::Planned,
        pr_number: None,
        issue: None,
        priority: vett_core::task::TaskPriority::Normal,
        created_at: ts("2026-11-26T12:00:00Z"),
        updated_at: ts("2026-11-26T12:00:00Z"),
    }
}

pub fn build_job(n: u128, command: &str, queued: &str) -> vett_core::build::BuildJob {
    use vett_core::build::{BuildJob, BuildPriority, BuildState};
    BuildJob {
        id: vett_core::ids::BuildJobId(Uuid::from_u128(n)),
        project: None,
        task: None,
        command: command.to_string(),
        cwd: PathBuf::from("/src/widget"),
        priority: BuildPriority::Interactive,
        state: BuildState::Queued,
        requested_by: "octocat".to_string(),
        queued_at: ts(queued),
        started_at: None,
        finished_at: None,
        exit_code: None,
        reason: None,
        log: PathBuf::from(format!("/logs/{n}.log")),
        target: vett_core::build::BuildTarget::Local,
        remote_source: None,
        fallback: None,
    }
}

/// A non-draft PR in `repo` requesting review, head `head-<number>`, base `main`.
pub fn review_request(repo: &str, number: u64, updated: &str) -> vett_core::review::ReviewRequest {
    vett_core::review::ReviewRequest {
        repo: slug(repo),
        number,
        title: format!("PR {number}"),
        author: "contributor".to_string(),
        url: format!("https://github.com/{repo}/pull/{number}"),
        base_ref: "main".to_string(),
        head_ref: format!("branch-{number}"),
        head_sha: format!("head-{number}"),
        updated_at: ts(updated),
        is_draft: false,
        milestone: None,
        labels: Vec::new(),
        board_status: None,
        reviews: vett_core::forge::PrReviews::default(),
        mergeable: vett_core::forge::MergeState::Unknown,
        ci_status: None,
    }
}

/// A queued review of `acme/widget#<number>` by project 1.
pub fn review_run(n: u128, number: u64, queued: &str) -> vett_core::review::ReviewRun {
    use vett_core::review::{Effort, ReviewRun, ReviewState};
    ReviewRun {
        id: vett_core::ids::ReviewId(Uuid::from_u128(n)),
        project: ProjectId(Uuid::from_u128(1)),
        repo: slug("acme/widget"),
        number,
        title: format!("PR {number}"),
        author: "contributor".to_string(),
        url: format!("https://github.com/acme/widget/pull/{number}"),
        base_ref: "main".to_string(),
        head_sha: format!("head-{number}"),
        effort: Effort::Medium,
        state: ReviewState::Queued,
        draft: None,
        reason: None,
        queued_at: ts(queued),
        started_at: None,
        finished_at: None,
        posted_at: None,
        guide: None,
        model: None,
        priority: vett_core::task::TaskPriority::Normal,
        cost_micros: None,
        force_over_cap: false,
        agents: 1,
        too_large: None,
        interruptions: 0,
    }
}

/// An open milestone `number` of `repo` titled `title`, with no due date.
pub fn milestone(repo: &str, number: u64, title: &str) -> vett_core::forge::Milestone {
    vett_core::forge::Milestone {
        repo: slug(repo),
        number,
        title: title.to_string(),
        description: String::new(),
        state: vett_core::forge::MilestoneState::Open,
        due_on: None,
        open_issues: 0,
        closed_issues: 0,
        url: format!("https://github.com/{repo}/milestone/{number}"),
    }
}

/// A label of `repo` with colour `ededed` and no description.
pub fn label(repo: &str, name: &str) -> vett_core::forge::Label {
    vett_core::forge::Label {
        repo: slug(repo),
        name: name.to_string(),
        color: "ededed".to_string(),
        description: String::new(),
    }
}

/// An open item of `repo`, in no milestone and without labels.
pub fn forge_item(
    repo: &str,
    kind: vett_core::forge::ItemKind,
    number: u64,
    updated: &str,
) -> vett_core::forge::ForgeItem {
    let path = match kind {
        vett_core::forge::ItemKind::Issue => "issues",
        vett_core::forge::ItemKind::Pr => "pull",
    };
    vett_core::forge::ForgeItem {
        repo: slug(repo),
        kind,
        number,
        title: format!("Item {number}"),
        author: "reporter".to_string(),
        state: ItemState::Open,
        url: format!("https://github.com/{repo}/{path}/{number}"),
        milestone: None,
        labels: Vec::new(),
        updated_at: ts(updated),
        body: String::new(),
        linked_prs: Vec::new(),
        board_status: None,
        parent: None,
        blocked_by: Vec::new(),
    }
}

pub fn view(number: u64, name: &str, layout: ViewLayout, filter: Option<&str>) -> ProjectView {
    ProjectView {
        number,
        name: name.to_string(),
        layout,
        filter: filter.map(str::to_string),
        sort: Vec::new(),
    }
}

pub fn project_entry(repo: &str, kind: ContentKind, number: u64) -> ProjectEntry {
    ProjectEntry {
        kind,
        repo: Some(slug(repo)),
        number,
        title: format!("Item {number}"),
        url: format!("https://github.com/{repo}/issues/{number}"),
        state: ItemState::Open,
        state_reason: String::new(),
        issue_type: None,
        parent: None,
        blocked_by: Vec::new(),
        labels: Vec::new(),
        assignees: Vec::new(),
        author: "reporter".to_string(),
        milestone: None,
        created_at: ts("2026-11-01T00:00:00Z"),
        updated_at: ts("2026-11-01T00:00:00Z"),
        closed_at: None,
        is_draft_pr: false,
        linked_prs: Vec::new(),
        fields: std::collections::BTreeMap::default(),
    }
}

/// A workflow of two steps: `a`, then `b`.
pub fn workflow(n: u128, name: &str) -> vett_core::workflow::Workflow {
    use vett_core::workflow::{Graph, Node, Workflow};
    let step = |id: &str, needs: &[&str]| Node {
        id: id.into(),
        title: format!("Step {id}"),
        goal: "do it".into(),
        needs: needs.iter().map(|n| (*n).to_owned()).collect(),
        ..Node::default()
    };
    Workflow {
        id: vett_core::ids::WorkflowId(Uuid::from_u128(n)),
        name: name.into(),
        description: String::new(),
        graph: Graph {
            nodes: vec![step("a", &[]), step("b", &["a"])],
        },
        updated_at: ts("2026-12-01T00:00:00Z"),
    }
}

/// A draft run of `task` through `graph`.
pub fn task_run(
    n: u128,
    task: &vett_core::task::Task,
    project: &Project,
    graph: vett_core::workflow::Graph,
) -> vett_core::workflow::WorkflowRun {
    vett_core::workflow::WorkflowRun {
        id: vett_core::ids::WorkflowRunId(Uuid::from_u128(n)),
        task: task.id,
        task_slug: task.slug.clone(),
        project: project.id,
        project_name: project.name.clone(),
        workflow: None,
        state: vett_core::workflow::RunState::Draft,
        graph,
        nodes: std::collections::BTreeMap::new(),
        why: None,
        reason: None,
        planning_session: None,
        cost_usd: 0.0,
        cost_unknown: false,
        cost_cap_usd: None,
        hold: None,
        created_at: ts("2026-12-01T00:00:00Z"),
        updated_at: ts("2026-12-01T00:00:00Z"),
    }
}
