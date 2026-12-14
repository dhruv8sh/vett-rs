//! Opening a task's pull request and creating issues: a draft step that changes nothing,
//! then the create step the client calls once the user confirmed.

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use vett_api::{
    BoardDto, BoardOutcomeDto, CreateIssueReq, CreatePrReq, IssueCreatedDto, IssueDraftDto,
    IssueDraftReq, LinkOutcomeDto, LinkedIssueDto, PrCreatedDto, PrDraftDto, PrDraftReq,
    ReleaseNotesDto, ReleaseNotesReq, TaskQuery,
};
use vett_core::authoring;
use vett_core::services::authoring::{CreateIssue, CreatePr, IssueOptions, PrOptions};
use vett_core::settings::{AgentClass, AgentProfile, ProfileOverride};

use super::reviews::find_project;
use super::tasks::{one, project_filter, target_project};
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

/// The writer of the profile's agent, recording what each call costs against `project`
/// and `reference`.
fn metered(
    s: &AppState,
    profile: &AgentProfile,
    project: vett_core::ids::ProjectId,
    reference: String,
) -> impl FnOnce() -> vett_core::services::authoring::WriterResult + use<> {
    let agent = s.agent.clone();
    let costs = s.costs.clone();
    let name = profile.agent.clone();
    move || {
        let inner = agent.writer_for(&name)?;
        let writer: std::sync::Arc<dyn vett_core::ports::DraftWriter> =
            std::sync::Arc::new(vett_core::services::costs::MeteredWriter {
                inner,
                costs,
                project: Some(project),
                reference,
            });
        Ok(writer)
    }
}

/// The project's `pr_issue` profile with this request's overrides, checked.
async fn profile(
    s: &AppState,
    project: vett_core::ids::ProjectId,
    over: ProfileOverride,
) -> Result<AgentProfile, ApiError> {
    s.settings
        .profile(Some(project), AgentClass::PrIssue)
        .await?
        .with(AgentClass::PrIssue, &over)
        .map_err(ApiError::invalid)
}

/// `POST /v1/tasks/{key}/pr/draft`.
pub async fn pr_draft(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<TaskQuery>,
    ApiJson(req): ApiJson<PrDraftReq>,
) -> Result<Json<PrDraftDto>, ApiError> {
    let project = project_filter(&s, q.project.as_deref()).await?;
    let task = s.tasks.resolve(project, &key).await?;
    let profile = profile(
        &s,
        task.project,
        ProfileOverride {
            agent: req.agent,
            model: req.model,
            effort: req.effort,
        },
    )
    .await?;
    if req.title.is_none() || req.body.is_none() {
        s.costs.gate(Some(task.project), req.force_over_cap).await?;
    }
    let writer = metered(&s, &profile, task.project, format!("pr:{}", task.slug));
    let _busy = s.keep_awake.helper_call();
    let plan = s
        .authoring
        .plan_pr(
            writer,
            task.id,
            PrOptions {
                base: req.base,
                title: req.title,
                body: req.body,
            },
            &profile,
        )
        .await?;
    Ok(Json(PrDraftDto {
        task: one(&s, &plan.task).await?,
        repo: plan.project.require_repo()?.to_string(),
        head: plan.task.branch.clone(),
        base: plan.base,
        ahead: plan.ahead,
        title: plan.draft.title,
        body: plan.draft.body,
        generated: plan.generated,
        template: plan.template,
        issue: plan.issue.map(|i| LinkedIssueDto {
            number: i.number,
            title: i.title,
            url: i.url,
            milestone: i.milestone,
            labels: i.labels,
        }),
    }))
}

/// `POST /v1/tasks/{key}/pr`.
pub async fn create_pr(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<TaskQuery>,
    ApiJson(req): ApiJson<CreatePrReq>,
) -> Result<Json<PrCreatedDto>, ApiError> {
    let project = project_filter(&s, q.project.as_deref()).await?;
    let task = s.tasks.resolve(project, &key).await?;
    let draft = req.draft;
    let created = s
        .authoring
        .create_pr(
            task.id,
            CreatePr {
                base: req.base,
                title: req.title,
                body: req.body,
                draft,
                milestone: req.milestone,
                labels: req.labels,
            },
        )
        .await?;
    let open = s
        .settings
        .flag(Some(created.project.id), "open_in_browser.on_create_pr")
        .await
        .unwrap_or(false);
    Ok(Json(PrCreatedDto {
        task: one(&s, &created.task).await?,
        repo: created.project.require_repo()?.to_string(),
        number: created.created.number,
        url: created.created.url,
        base: created.base,
        head: created.task.branch.clone(),
        draft,
        remote: created.remote,
        warnings: created.warnings,
        open_in_browser: open,
    }))
}

/// `POST /v1/issues/draft`.
pub async fn issue_draft(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<IssueDraftReq>,
) -> Result<Json<IssueDraftDto>, ApiError> {
    let mut description = req.description.clone();
    let mut source = None;
    let mut review_project = None;
    if let Some(r) = &req.from_review {
        if description.is_some() {
            return Err(ApiError::usage(
                "give a description or a review comment, not both",
            ));
        }
        let index = r
            .comment
            .checked_sub(1)
            .ok_or_else(|| ApiError::usage("review comments are numbered from 1"))?;
        let run = s.reviews.resolve(&r.review).await?;
        let finding = authoring::review_finding(&run, index)?;
        description = Some(authoring::finding_body(&finding));
        source = Some(finding.source);
        review_project = Some(run.project);
    }
    let project = match (req.project.as_deref(), review_project) {
        (Some(selector), _) => find_project(&s, selector).await?,
        (None, Some(id)) => s.projects.find(&id.to_string()).await?,
        (None, None) => target_project(&s, None, req.cwd.as_deref()).await?,
    };
    let profile = profile(
        &s,
        project.id,
        ProfileOverride {
            agent: req.agent,
            model: req.model,
            effort: req.effort,
        },
    )
    .await?;
    if description.is_some() && (req.title.is_none() || req.body.is_none()) {
        s.costs.gate(Some(project.id), req.force_over_cap).await?;
    }
    let repo = project.require_repo()?.clone();
    let reference = source.clone().unwrap_or_else(|| format!("issue:{repo}"));
    let writer = metered(&s, &profile, project.id, reference);
    let _busy = s.keep_awake.helper_call();
    let plan = s
        .authoring
        .plan_issue(
            writer,
            project.id,
            IssueOptions {
                description,
                source: source.clone(),
                milestone: req.milestone,
                title: req.title,
                body: req.body,
            },
            &profile,
        )
        .await?;
    Ok(Json(IssueDraftDto {
        project: plan.project.name.clone(),
        project_id: plan.project.id.to_string(),
        repo: repo.to_string(),
        title: plan.draft.title,
        body: plan.draft.body,
        generated: plan.generated,
        templates: plan.templates,
        source,
    }))
}

/// `POST /v1/forge/milestones/notes`: the agent drafts release notes from the milestone's
/// closed issues and merged pull requests. Changes nothing.
pub async fn release_notes(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<ReleaseNotesReq>,
) -> Result<Json<ReleaseNotesDto>, ApiError> {
    let repo: vett_core::project::RepoSlug = req
        .repo
        .parse()
        .map_err(|e: vett_core::project::ParseSlugError| ApiError::usage(e.to_string()))?;
    let (project, brief) = s.milestones.release_brief(&repo, &req.milestone).await?;
    let profile = profile(
        &s,
        project.id,
        ProfileOverride {
            agent: req.agent,
            model: req.model,
            effort: req.effort,
        },
    )
    .await?;
    s.costs.gate(Some(project.id), req.force_over_cap).await?;
    let writer = metered(
        &s,
        &profile,
        project.id,
        format!("release-notes:{repo}:{}", brief.milestone),
    )()?;
    let _busy = s.keep_awake.helper_call();
    let issues = brief.issues.iter().map(|i| i.number).collect();
    let pull_requests = brief.pull_requests.iter().map(|p| p.number).collect();
    let milestone = brief.milestone.clone();
    let raw = writer
        .write_draft(&authoring::DraftRequest::ReleaseNotes(brief), &[], &profile)
        .await
        .map_err(vett_core::error::CoreError::from)?
        .value;
    let draft = authoring::clean_draft(&raw, None)?;
    Ok(Json(ReleaseNotesDto {
        repo: repo.to_string(),
        milestone,
        project_id: project.id.to_string(),
        title: draft.title,
        body: draft.body,
        issues,
        pull_requests,
        release: None,
    }))
}

/// `POST /v1/issues`.
pub async fn create_issue(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<CreateIssueReq>,
) -> Result<Json<IssueCreatedDto>, ApiError> {
    let project = target_project(&s, req.project.as_deref(), req.cwd.as_deref()).await?;
    let created = s
        .authoring
        .create_issue(
            project.id,
            CreateIssue {
                title: req.title,
                body: req.body,
                milestone: req.milestone.clone(),
                labels: req.labels.clone(),
                status: req.status,
                parent: req.parent,
                blocked_by: req.blocked_by,
            },
        )
        .await?;
    if let Some(repo) = &project.repo {
        s.forge_query.invalidate_graph(repo);
    }
    let open = s
        .settings
        .flag(Some(project.id), "open_in_browser.on_create_issue")
        .await
        .unwrap_or(false);
    Ok(Json(IssueCreatedDto {
        project: project.name.clone(),
        project_id: project.id.to_string(),
        repo: project.require_repo()?.to_string(),
        number: created.created.number,
        url: created.created.url,
        title: created.title,
        milestone: req.milestone,
        labels: req.labels,
        board: created.board.map(|b| BoardOutcomeDto {
            board: b.board,
            status: b.status,
            error: b.error,
        }),
        parent: created.parent.map(link_outcome),
        blocked_by: created.blocked_by.into_iter().map(link_outcome).collect(),
        open_in_browser: open,
    }))
}

fn link_outcome(l: vett_core::services::authoring::LinkOutcome) -> LinkOutcomeDto {
    LinkOutcomeDto {
        number: l.number,
        error: l.error,
    }
}

/// `GET /v1/projects/{selector}/board`.
pub async fn board(
    State(s): State<AppState>,
    UrlPath(selector): UrlPath<String>,
) -> Result<Json<BoardDto>, ApiError> {
    let project = find_project(&s, &selector).await?;
    let board = s.authoring.board(project.id).await?;
    Ok(Json(match board {
        Some(b) => BoardDto {
            configured: true,
            number: Some(b.number),
            title: Some(b.title),
            statuses: b.statuses,
        },
        None => BoardDto {
            configured: false,
            number: None,
            title: None,
            statuses: Vec::new(),
        },
    }))
}
