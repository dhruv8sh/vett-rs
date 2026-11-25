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

// Used by the SSE route added in the next task.
#[allow(dead_code)]
pub fn event(e: &Event) -> EventDto {
    EventDto {
        seq: e.seq,
        at: e.at.to_string(),
        kind: e.kind.as_str().to_string(),
        project: e.project.map(|p| p.to_string()),
        payload: e.payload.clone(),
    }
}
