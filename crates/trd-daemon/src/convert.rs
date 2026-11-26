use trd_api::{
    EventDto, IssueDto, ItemStateDto, ListDto, ProjectDto, PullRequestDto, WarningDto, WorktreeDto,
};
use trd_core::event::Event;
use trd_core::forge::{Issue, ItemState, PullRequest};
use trd_core::project::Project;
use trd_core::services::forge_query::{Listing, RepoWarning};
use trd_core::services::worktrees::WorktreeView;

use crate::error::port_code;

pub fn project(p: &Project) -> ProjectDto {
    ProjectDto {
        id: p.id.to_string(),
        name: p.name.clone(),
        root: p.root.display().to_string(),
        repo: p.repo.to_string(),
        default_branch: p.default_branch.clone(),
        registered_at: p.registered_at.to_string(),
    }
}

fn state(s: ItemState) -> ItemStateDto {
    match s {
        ItemState::Open => ItemStateDto::Open,
        ItemState::Closed => ItemStateDto::Closed,
        ItemState::Merged => ItemStateDto::Merged,
    }
}

pub fn pr(p: PullRequest) -> PullRequestDto {
    PullRequestDto {
        repo: p.repo.to_string(),
        number: p.number,
        title: p.title,
        author: p.author,
        state: state(p.state),
        draft: p.is_draft,
        url: p.url,
        head_ref: p.head_ref,
        updated_at: p.updated_at.to_string(),
    }
}

pub fn issue(i: Issue) -> IssueDto {
    IssueDto {
        repo: i.repo.to_string(),
        number: i.number,
        title: i.title,
        author: i.author,
        assignees: i.assignees,
        state: state(i.state),
        labels: i.labels,
        url: i.url,
        updated_at: i.updated_at.to_string(),
    }
}

pub fn worktree(v: WorktreeView) -> WorktreeDto {
    WorktreeDto {
        project: v.project,
        path: v.entry.path.display().to_string(),
        branch: v.entry.branch,
        head: v.entry.head,
        detached: v.entry.detached,
        managed: v.managed,
    }
}

fn warning(w: RepoWarning) -> WarningDto {
    WarningDto {
        repo: w.repo.to_string(),
        code: port_code(w.error.kind),
        message: w.error.message,
        hint: w.error.hint,
    }
}

pub fn listing<T, U>(l: Listing<T>, f: impl Fn(T) -> U) -> ListDto<U> {
    ListDto {
        items: l.items.into_iter().map(f).collect(),
        warnings: l.warnings.into_iter().map(warning).collect(),
    }
}

pub fn event(e: &Event) -> EventDto {
    EventDto {
        seq: e.seq,
        at: e.at.to_string(),
        kind: e.kind.as_str().to_string(),
        project: e.project.map(|p| p.to_string()),
        payload: e.payload.clone(),
    }
}

pub fn task(t: &trd_core::task::Task, project: &str) -> trd_api::TaskDto {
    use trd_core::task::TaskOwner;
    trd_api::TaskDto {
        id: t.id.to_string(),
        project: project.to_string(),
        project_id: t.project.to_string(),
        name: t.name.clone(),
        slug: t.slug.clone(),
        kind: t.kind.as_str().to_string(),
        owner: t.owner.as_ref().map(|o| match o {
            TaskOwner::Human { login } => login.clone(),
            TaskOwner::Agent => "agent".to_string(),
        }),
        branch: t.branch.clone(),
        base: t.base.clone(),
        worktree: t.worktree.display().to_string(),
        owned_paths: t.owned_paths.clone(),
        status: t.status.as_str().to_string(),
        created_at: t.created_at.to_string(),
        updated_at: t.updated_at.to_string(),
    }
}

pub fn build(
    j: &trd_core::build::BuildJob,
    project: Option<&str>,
    waiting: Option<&str>,
) -> trd_api::BuildDto {
    let id = j.id.to_string();
    trd_api::BuildDto {
        // The end of the id: UUIDv7's leading characters are a timestamp.
        short_id: id[id.len().saturating_sub(8)..].to_string(),
        id,
        project: project.map(str::to_string),
        task: j.task.map(|t| t.to_string()),
        command: j.command.clone(),
        cwd: j.cwd.display().to_string(),
        priority: j.priority.as_str().to_string(),
        state: j.state.as_str().to_string(),
        requested_by: j.requested_by.clone(),
        queued_at: j.queued_at.to_string(),
        started_at: j.started_at.map(|t| t.to_string()),
        finished_at: j.finished_at.map(|t| t.to_string()),
        exit_code: j.exit_code,
        reason: j.reason.clone(),
        log: j.log.display().to_string(),
        waiting: (j.state == trd_core::build::BuildState::Queued)
            .then(|| waiting.map(str::to_string))
            .flatten(),
    }
}
