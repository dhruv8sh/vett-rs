use std::io::IsTerminal;

use futures::FutureExt;
use std::time::Duration;

use serde::Serialize;
use vett_api::posting::{self, PostOutcome};
use vett_api::{
    CreateTaskReq, ErrorBody, ErrorCode, GuideSelectionDto, ListDto, ProjectDto,
    RegisterProjectReq, ReviewDraftDto, ReviewDto, ReviewListParams, ReviewLogDto, ReviewLogParams,
    ReviewPrRef, ReviewRequestDto, ReviewRequestsParams, SettingsDto, StartReviewsRequest, TaskDto,
    routes,
};

use super::apps;
use super::review_guide::{self, GuideFlag};
use super::{CmdResult, cwd};
use crate::cli::{ReviewCommand, ReviewStartArgs};
use crate::ctx::Ctx;
use crate::output;
use crate::review_fmt::{
    draft_from_toml, draft_to_toml, is_deduplicated, parse_pr_ref, render_bulk_preview,
    render_post_preview, render_review_styled,
};

const POLL: Duration = Duration::from_millis(200);

/// `vett review list`: of the projects named (every project when none).
async fn list(ctx: &Ctx, state: &[String], limit: u32, project: &[String]) -> CmdResult {
    // Resolved here: a path like `.` works, and an older daemon that ignores the filter is
    // filtered after it.
    let projects = super::find_projects(ctx, project).await?;
    let mut runs = ctx
        .client
        .reviews(&ReviewListParams {
            state: (!state.is_empty()).then(|| state.join(",")),
            limit,
            project: match projects.as_slice() {
                [one] => Some(one.id.clone()),
                _ => None,
            },
            projects: super::project_ids(&projects),
            ..Default::default()
        })
        .await?;
    if !projects.is_empty() {
        runs.retain(|r| projects.iter().any(|p| p.id == r.project_id));
    }
    output::reviews(ctx.json, &runs, |_| false);
    Ok(())
}

pub async fn run(ctx: &Ctx, command: ReviewCommand) -> CmdResult {
    match command {
        ReviewCommand::Requests { project } => {
            let projects = super::find_projects(ctx, &project).await?;
            let list: ListDto<ReviewRequestDto> = ctx
                .client
                .review_requests_query(&ReviewRequestsParams {
                    projects: super::project_ids(&projects),
                    ..Default::default()
                })
                .await?;
            output::review_requests(ctx.json, &list);
        }
        ReviewCommand::Start(args) => start(ctx, args).await?,
        ReviewCommand::Checkout { pr, project } => checkout(ctx, &pr, project).await?,
        ReviewCommand::List {
            state,
            limit,
            project,
        } => list(ctx, &state, limit, &project).await?,
        ReviewCommand::Show { review } => {
            let run = ctx.client.review(&review).await?;
            if ctx.json {
                output::print_json(&run);
            } else {
                output::emit_raw(&render_review_styled(&run, crate::style::color()));
            }
        }
        ReviewCommand::Edit { review } => edit(ctx, &review).await?,
        ReviewCommand::Post {
            review,
            all,
            project,
            yes,
            allow_stale,
        } => match review.as_slice() {
            // clap's `requires` does not see an unset --all as missing.
            _ if project.is_some() && !all => {
                return Err(ErrorBody::new(
                    ErrorCode::Usage,
                    "--project only applies together with --all",
                ));
            }
            [one] if !all => post(ctx, one, yes, allow_stale).await?,
            _ => {
                let targets = if all {
                    Targets::All { project }
                } else {
                    Targets::Keys(review)
                };
                bulk_post(ctx, targets, yes, allow_stale).await?;
            }
        },
        ReviewCommand::Cancel { review } => {
            let run = ctx
                .client
                .cancel_review(&review, Some("cancelled from the command line"))
                .await?;
            if ctx.json {
                output::print_json(&run);
            } else {
                out!(
                    "Cancelling review {} of {}#{}",
                    run.short_id,
                    run.repo,
                    run.number
                );
            }
        }
        ReviewCommand::Delete { reviews } => delete(ctx, &reviews).await?,
        ReviewCommand::Log { review, follow } => log(ctx, &review, follow).await?,
        ReviewCommand::Open { review, print } => {
            let run: ReviewDto = ctx.client.get(&routes::review(&review)).await?;
            super::item::open_or_print(ctx, Some(&run.project_id), &run.url, print).await?;
        }
        ReviewCommand::Retry {
            review,
            force_over_cap,
            agents,
        } => retry(ctx, &review, force_over_cap, agents).await?,
        ReviewCommand::Guide(args) => review_guide::run(ctx, args).await?,
    }
    Ok(())
}

// ---- checkout ----

/// Creates a `review` task whose worktree starts at the pull request's head.
async fn checkout(ctx: &Ctx, text: &str, project: Option<String>) -> CmdResult {
    let pr = parse_pr_ref(text)?;
    let project = pr.repo.or(project);
    let cwd = match project {
        Some(_) => None,
        None => Some(cwd()?.display().to_string()),
    };
    let req = CreateTaskReq {
        name: format!("review #{}", pr.number),
        project,
        cwd,
        kind: Some("review".to_string()),
        base: None,
        owned_paths: Vec::new(),
        priority: None,
        issue: None,
        pr: Some(pr.number),
        adopt_pr: None,
    };
    let task: TaskDto = ctx.client.post(routes::TASKS, &req).await.map_err(|e| {
        let mut body = ErrorBody::from(e);
        if body.code == ErrorCode::Conflict {
            body.hint = Some(format!(
                "it is already checked out: see `vett task show review-{n}`; to start over, `vett task abandon review-{n} --remove-worktree` first",
                n = pr.number
            ));
        }
        body
    })?;
    if ctx.json {
        output::print_json(&task);
    } else {
        out!(
            "Checked out #{} of {} at {} (branch {})",
            pr.number,
            task.project,
            task.worktree,
            task.branch
        );
        out!(
            "Remove it with `vett task abandon {} --remove-worktree`, or `vett worktree prune` once the PR merged",
            task.slug
        );
    }
    Ok(())
}

// ---- delete ----

/// Deletes ended reviews one after another, saying each; stops at the first that cannot be.
async fn delete(ctx: &Ctx, reviews: &[String]) -> CmdResult {
    let mut deleted = Vec::with_capacity(reviews.len());
    for review in reviews {
        let run = ctx.client.delete_review(review).await?;
        if !ctx.json {
            out!(
                "Deleted review {} of {}#{} ({})",
                run.short_id,
                run.repo,
                run.number,
                run.state
            );
        }
        deleted.push(run);
    }
    if ctx.json {
        output::print_json(&deleted);
    }
    Ok(())
}

// ---- retry ----

/// How many agents a retry of `old` uses: `agents` when given; for a run that failed as too
/// large for one agent, as many as its diff takes once the user agreed (in a terminal;
/// elsewhere `Refused`, naming the flag); else the run's own.
fn retry_agents(ctx: &Ctx, old: &ReviewDto, agents: Option<u32>) -> Result<Option<u32>, ErrorBody> {
    let Some(t) = old.too_large.filter(|_| agents.is_none()) else {
        return Ok(agents.or((old.agents > 1).then_some(old.agents)));
    };
    let mib = |b: u64| b.div_ceil(1024 * 1024);
    let hint = format!(
        "to review it with {n} agents: `vett review retry {} --agents {n}`",
        old.short_id,
        n = t.agents
    );
    if ctx.json || !should_prompt() {
        return Err(ErrorBody::new(
            ErrorCode::Refused,
            format!(
                "{}#{} is too large for one agent: its diff is {} MiB, and one agent reviews at \
                 most {} MiB, so it takes {} agents",
                old.repo,
                old.number,
                mib(t.diff_bytes),
                mib(t.limit_bytes),
                t.agents
            ),
        )
        .with_hint(hint));
    }
    eprintln!(
        "{}#{} is too large for one agent: its diff is {} MiB, and one agent reviews at most {} \
         MiB.\n{} agents can review it side by side, each a part of the files; their findings \
         come back as one draft, at about the cost of {} reviews.",
        old.repo,
        old.number,
        mib(t.diff_bytes),
        mib(t.limit_bytes),
        t.agents,
        t.agents
    );
    let yes = dialoguer::Confirm::new()
        .with_prompt(format!("Review it with {} agents?", t.agents))
        .default(false)
        .interact_opt()
        .ok()
        .flatten()
        .unwrap_or(false);
    if !yes {
        return Err(ErrorBody::new(ErrorCode::Refused, "nothing was started").with_hint(hint));
    }
    Ok(Some(t.agents))
}

/// `vett review retry`: `vett review start` for the same pull request with the old run's
/// effort, model, priority and agents. The guide is chosen as `start` chooses it
/// (remembered or asked).
async fn retry(ctx: &Ctx, key: &str, force_over_cap: bool, agents: Option<u32>) -> CmdResult {
    use clap::ValueEnum;
    let old: ReviewDto = ctx.client.get(&routes::review(key)).await?;
    if !matches!(old.state.as_str(), "failed" | "cancelled") {
        let hint = match old.state.as_str() {
            "drafted" => format!("show the draft with `vett review show {}`", old.short_id),
            "posted" => format!(
                "review the pull request afresh with `vett review start {}#{}`",
                old.repo, old.number
            ),
            _ => format!("follow it with `vett review log {} -f`", old.short_id),
        };
        return Err(ErrorBody::new(
            ErrorCode::Refused,
            format!(
                "review {} is {}; only failed or cancelled reviews are retried",
                old.short_id, old.state
            ),
        )
        .with_hint(hint));
    }
    let agents = retry_agents(ctx, &old, agents)?;
    let args = ReviewStartArgs {
        // By the run's project id: the repository may be registered as several projects.
        prs: vec![old.number.to_string()],
        pending: false,
        older_than: None,
        effort: crate::cli::EffortArg::from_str(&old.effort, true).ok(),
        model: old.model,
        agent: None,
        project: Some(old.project_id),
        guide: None,
        no_guide: false,
        priority: crate::cli::PriorityArg::from_str(&old.priority, true).ok(),
        force_over_cap,
        agents,
        selection: super::SelectionArgs::default(),
    };
    start(ctx, args).await
}

// ---- start ----

/// The project of the current directory, registered on first use like `vett list` does.
pub(super) async fn current_project(ctx: &Ctx) -> Result<String, ErrorBody> {
    let project: ProjectDto = ctx
        .client
        .post(
            routes::PROJECTS,
            &RegisterProjectReq {
                path: cwd()?.display().to_string(),
            },
        )
        .await
        .map_err(|e| {
            let mut body = ErrorBody::from(e);
            if body.code == ErrorCode::Invalid || body.code == ErrorCode::NotFound {
                body.hint = Some(
                    "run inside a registered repository, or pass --project or `owner/repo#N`"
                        .to_string(),
                );
            }
            body
        })?;
    Ok(project.id)
}

async fn start(ctx: &Ctx, args: ReviewStartArgs) -> CmdResult {
    if args.older_than.is_some() && !args.pending {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "--older-than only applies together with --pending",
        ));
    }
    let mut request = StartReviewsRequest {
        effort: args.effort.map(|e| e.as_str().to_string()),
        model: args.model.clone(),
        agent: args.agent.clone(),
        priority: args.priority.map(|p| p.as_str().to_string()),
        force_over_cap: args.force_over_cap,
        agents: args.agents,
        // The outer `model` and `effort` are the authoritative ones: the selection's stay unset.
        selection: args.selection.to_dto(),
        ..Default::default()
    };
    if args.selection.dry_run_selection {
        // The real start's precedence: an `owner/repo#N` slug, then --project, then here.
        let slug = match args.prs.first() {
            Some(pr) => parse_pr_ref(pr)?.repo,
            None => None,
        };
        let project = match slug.or_else(|| args.project.clone()) {
            Some(p) => p,
            None => current_project(ctx).await?,
        };
        let mut selection = request.selection.clone();
        selection.model.clone_from(&request.model);
        selection.effort.clone_from(&request.effort);
        return super::selection_args::dry_run(ctx, &project, "review", selection).await;
    }
    if args.pending {
        request.pending = true;
        request.older_than_secs = args.older_than;
        request.project.clone_from(&args.project);
    } else {
        let mut current = None;
        for text in &args.prs {
            let pr = parse_pr_ref(text)?;
            let project = match (pr.repo, &args.project) {
                (Some(slug), _) => slug,
                (None, Some(project)) => project.clone(),
                (None, None) => {
                    if current.is_none() {
                        current = Some(current_project(ctx).await?);
                    }
                    current.clone().unwrap_or_default()
                }
            };
            request.prs.push(ReviewPrRef {
                project,
                number: pr.number,
            });
        }
    }
    choose_guides(ctx, &args, &mut request).await?;
    let requested_at = jiff::Timestamp::now().as_second();
    let runs = ctx.client.start_reviews(&request).await.map_err(|e| {
        let mut body = ErrorBody::from(e);
        if body.code == ErrorCode::NotFound && body.hint.is_none() {
            body.hint = Some(
                "pull requests are reviewed in registered projects: run `vett project add` inside the repository"
                    .to_string(),
            );
        }
        body
    })?;
    if ctx.json {
        return {
            output::print_json(&runs);
            Ok(())
        };
    }
    if runs.is_empty() {
        out!("No pull requests are waiting for your review.");
        return Ok(());
    }
    output::reviews(false, &runs, |r| is_deduplicated(r, requested_at));
    let existing = runs
        .iter()
        .filter(|r| is_deduplicated(r, requested_at))
        .count();
    out!(
        "Started {}, deduplicated {existing}. Follow with `vett review log <id> -f`, then `vett review show <id>`.",
        runs.len() - existing
    );
    Ok(())
}

/// Sets the request's guide from `--guide`/`--no-guide`, and, per project, uses the
/// remembered choice (saying so) or asks on a terminal (see `review_guide::guide_step`).
async fn choose_guides(
    ctx: &Ctx,
    args: &ReviewStartArgs,
    request: &mut StartReviewsRequest,
) -> CmdResult {
    let flag = review_guide::flag(args.guide.as_deref(), args.no_guide);
    let interactive = review_guide::interactive(ctx.json);
    // A relative path typed inside a project is rebased onto that project's root; in the
    // others it is relative to their roots.
    let here = match &flag {
        GuideFlag::Path(typed) if !std::path::Path::new(typed).is_absolute() => {
            review_guide::Here::locate(ctx).await?
        }
        GuideFlag::Unset if interactive => review_guide::Here::locate(ctx).await?,
        _ => None,
    };
    match &flag {
        GuideFlag::Path(path) => {
            request.guide = GuideSelectionDto::Path(path.clone());
            if let Some(here) = &here {
                let rebased = here.guide_path(&here.project_id, path);
                if &rebased != path {
                    request
                        .guides
                        .insert(here.project_id.clone(), GuideSelectionDto::Path(rebased));
                }
            }
        }
        GuideFlag::NoGuide => request.guide = GuideSelectionDto::None,
        GuideFlag::Unset => {}
    }
    if flag == GuideFlag::NoGuide || (!interactive && flag != GuideFlag::Unset) {
        return Ok(());
    }
    let projects: Vec<String> = if request.pending {
        match &request.project {
            Some(project) => vec![project.clone()],
            // Which projects have pending requests asks GitHub: only worth it to ask.
            None if interactive => {
                let list = ctx.client.review_requests(None).await?;
                review_guide::pending_projects(
                    &list.items,
                    args.older_than,
                    jiff::Timestamp::now().as_second(),
                )
            }
            None => Vec::new(),
        }
    } else {
        request.prs.iter().map(|p| p.project.clone()).collect()
    };
    let chosen = review_guide::choose(ctx, &projects, &flag, interactive, here.as_ref()).await?;
    request.guides.extend(chosen);
    Ok(())
}

// ---- edit ----

/// Runs the editor of `project`'s settings on `path` (blocking).
pub(crate) async fn edit_file(
    ctx: &Ctx,
    project: Option<&str>,
    path: &std::path::Path,
) -> Result<(), ErrorBody> {
    let settings = apps::settings(ctx, project).await;
    let editor = apps::editor(settings.as_ref());
    let path = path.to_path_buf();
    // The editor may block on its own, so keep it off the async runtime's threads.
    tokio::task::spawn_blocking(move || apps::run_editor(&editor, &path))
        .await
        .map_err(|e| ErrorBody::internal(e.to_string()))?
}

/// Keeps `file` (the user's edits) so a failed save is not lost, and says where. The file is
/// unique and private (0600); it is only reported once it exists.
fn keep_copy(file: tempfile::NamedTempFile) -> String {
    let text = std::fs::read_to_string(file.path()).unwrap_or_default();
    match file.keep() {
        Ok((_, path)) => format!("your edited file is kept at {}", path.display()),
        Err(e) => {
            eprintln!("vett: cannot keep the edited file ({e}); its content follows:\n{text}");
            "your edits could not be kept as a file; they are printed above".to_string()
        }
    }
}

async fn edit(ctx: &Ctx, key: &str) -> CmdResult {
    let run = ctx.client.review(key).await?;
    let Some(original) = run.draft.clone() else {
        return Err(ErrorBody::new(
            ErrorCode::Refused,
            format!(
                "review {} has no draft to edit (state: {})",
                run.short_id, run.state
            ),
        ));
    };
    let settings = apps::settings(ctx, Some(&run.project_id)).await;
    if ctx.json && !std::io::stdin().is_terminal() && !apps::editor_chosen(settings.as_ref()) {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "no terminal and no $VISUAL or $EDITOR to edit the draft with",
        )
        .with_hint(
            "set apps.editor or $EDITOR to a command that edits the file, or run on a terminal",
        ));
    }
    let text = draft_to_toml(&original);
    let mut file = tempfile::Builder::new()
        .prefix(&format!("vett-review-{}-", run.short_id))
        .suffix(".toml")
        .tempfile()
        .map_err(|e| ErrorBody::internal(format!("cannot create a temporary file: {e}")))?;
    std::io::Write::write_all(&mut file, text.as_bytes())
        .map_err(|e| ErrorBody::internal(format!("cannot write the temporary file: {e}")))?;
    let editor = apps::editor(settings.as_ref());
    let path = file.path().to_path_buf();
    // The editor may block on its own, so keep it off the async runtime's threads.
    let ran = tokio::task::spawn_blocking(move || apps::run_editor(&editor, &path))
        .await
        .map_err(|e| ErrorBody::internal(e.to_string()))?;
    if let Err(mut body) = ran {
        // An editor that exits non-zero may still have saved: do not lose the edits.
        let kept = keep_copy(file);
        body.hint = Some(kept);
        return Err(body);
    }
    let edited = std::fs::read_to_string(file.path())
        .map_err(|e| ErrorBody::internal(format!("cannot read the edited file: {e}")))?;

    if edited == text {
        unchanged(ctx, &run);
        return Ok(());
    }
    let draft = match draft_from_toml(&edited) {
        Ok(d) => d,
        Err(e) => {
            let kept = keep_copy(file);
            return Err(ErrorBody::new(
                ErrorCode::Invalid,
                format!("the edited draft is invalid: {e}"),
            )
            .with_hint(format!("{kept}; fix it and run `vett review edit` again")));
        }
    };
    if draft == original {
        out!(
            "No changes; the draft of review {} is as it was.",
            run.short_id
        );
        return Ok(());
    }
    match ctx.client.edit_review_draft(&run.id, &draft).await {
        Ok(updated) => {
            report_saved(ctx, &updated, &draft);
            Ok(())
        }
        Err(e) => {
            let mut body = ErrorBody::from(e);
            let kept = keep_copy(file);
            body.hint = Some(match body.hint.take() {
                Some(h) => format!("{h}; {kept}"),
                None => kept,
            });
            Err(body)
        }
    }
}

/// Nothing to save: `--json` still gets its one document (the review as it is).
fn unchanged(ctx: &Ctx, run: &ReviewDto) {
    if ctx.json {
        output::print_json(run);
    } else {
        out!(
            "No changes; the draft of review {} is as it was.",
            run.short_id
        );
    }
}

fn report_saved(ctx: &Ctx, run: &ReviewDto, draft: &ReviewDraftDto) {
    if ctx.json {
        return output::print_json(run);
    }
    let included = draft.comments.iter().filter(|c| c.included).count();
    out!(
        "Saved the draft of review {}: {}, {} comment(s), {included} included.",
        run.short_id,
        draft.verdict,
        draft.comments.len()
    );
}

// ---- post ----

/// Interactive only when a person can answer: all three streams are terminals, and no
/// `--json` or `--yes` asked for no prompt.
fn should_prompt() -> bool {
    std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::io::stderr().is_terminal()
}

async fn post(ctx: &Ctx, key: &str, yes: bool, allow_stale: bool) -> CmdResult {
    let run = ctx.client.review(key).await?;
    let Some(draft) = run.draft.as_ref().filter(|_| run.state == "drafted") else {
        return Err(ErrorBody::new(
            ErrorCode::Refused,
            format!(
                "review {} cannot be posted (state: {}); only a drafted review can",
                run.short_id, run.state
            ),
        ));
    };
    if !yes {
        if ctx.json || !should_prompt() {
            return Err(ErrorBody::new(
                ErrorCode::Usage,
                "posting to GitHub needs confirmation, and there is no terminal to ask on",
            )
            .with_hint(format!(
                "review it with `vett review show {}`, then pass --yes",
                run.short_id
            )));
        }
        output::emit_raw(&render_post_preview(&run, draft));
        let confirmed = dialoguer::Confirm::new()
            .with_prompt("Post this review to GitHub?")
            .default(false)
            .interact_opt()
            .ok()
            .flatten()
            .unwrap_or(false);
        if !confirmed {
            return Err(ErrorBody::new(ErrorCode::Refused, "not posted: declined"));
        }
    } else if !ctx.json {
        output::emit_raw(&render_post_preview(&run, draft));
    }
    let posted = ctx
        .client
        .post_review_expecting(&run.id, allow_stale, Some(draft))
        .await
        .map_err(|e| explain_post_error(ErrorBody::from(e), key, allow_stale))?;
    if ctx.json {
        output::print_json(&posted);
    } else {
        out!(
            "Posted review {} on {}#{}: {}",
            posted.short_id,
            posted.repo,
            posted.number,
            posted.url
        );
    }
    let settings = apps::settings(ctx, Some(&posted.project_id)).await;
    if apps::flag(
        settings.as_ref(),
        "open_in_browser.after_review_post",
        false,
    ) && let Err(e) = apps::open_url(settings.as_ref(), &posted.url)
    {
        eprintln!("warning: {e}");
    }
    Ok(())
}

// ---- bulk post ----

/// What `vett review post` posts when it is more than one id.
enum Targets {
    Keys(Vec<String>),
    All { project: Option<String> },
}

/// The drafted runs to post, each with the draft that is shown (and must still be stored when
/// it is posted). Every named review must exist and be drafted, or nothing is posted.
async fn bulk_targets(ctx: &Ctx, targets: Targets) -> Result<Vec<ReviewDto>, ErrorBody> {
    let runs = match targets {
        Targets::Keys(keys) => {
            let mut runs: Vec<ReviewDto> = Vec::with_capacity(keys.len());
            for key in &keys {
                let run = ctx.client.review(key).await?;
                if run.state != "drafted" || run.draft.is_none() {
                    return Err(ErrorBody::new(
                        ErrorCode::Refused,
                        format!(
                            "review {} cannot be posted (state: {}); only a drafted review can; nothing was posted",
                            run.short_id, run.state
                        ),
                    ));
                }
                if !runs.iter().any(|r| r.id == run.id) {
                    runs.push(run);
                }
            }
            runs
        }
        Targets::All { project } => {
            let project_id = match project {
                Some(selector) => Some(project_id(ctx, &selector).await?),
                None => None,
            };
            let mut runs = ctx
                .client
                .reviews(&ReviewListParams {
                    state: Some("drafted".to_string()),
                    limit: 500,
                    project: None,
                    ..Default::default()
                })
                .await?;
            runs.retain(|r| {
                r.state == "drafted"
                    && r.draft.is_some()
                    && project_id.as_ref().is_none_or(|p| &r.project_id == p)
            });
            // Oldest first: the order they were drafted in.
            runs.reverse();
            runs
        }
    };
    Ok(runs)
}

/// The id of a registered project named by its name, id, root path or `owner/repo`.
async fn project_id(ctx: &Ctx, selector: &str) -> Result<String, ErrorBody> {
    find_project(ctx, selector).await.map(|p| p.id)
}

/// The registered project named by its name, id, root path or `owner/repo`.
pub(super) async fn find_project(ctx: &Ctx, selector: &str) -> Result<ProjectDto, ErrorBody> {
    let projects: Vec<ProjectDto> = ctx.client.get(routes::PROJECTS).await?;
    let path = std::fs::canonicalize(selector)
        .ok()
        .map(|p| p.display().to_string());
    projects
        .into_iter()
        .find(|p| {
            [&p.name, &p.id, &p.repo, &p.root].contains(&&selector.to_string())
                || path.as_ref() == Some(&p.root)
        })
        .ok_or_else(|| {
            ErrorBody::new(ErrorCode::NotFound, format!("no project `{selector}`"))
                .with_hint("see the registered projects with `vett project list`")
        })
}

/// One review's outcome in `vett review post --json` with several reviews.
#[derive(Debug, Serialize)]
struct BulkResult {
    id: String,
    pr: String,
    outcome: PostOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<ErrorBody>,
}

#[derive(Debug, Serialize)]
struct BulkDoc {
    results: Vec<BulkResult>,
    /// Set after Ctrl-C: these were not attempted.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    not_attempted: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    interrupted: bool,
}

/// The exit code of a bulk post (see `vett review post --help`): 0 when all were posted; else 7
/// if any is ambiguous or failed as unavailable; else the first other error's code; else 4
/// (only stale or refused ones).
fn bulk_exit_code(results: &[BulkResult]) -> u8 {
    let failed: Vec<&BulkResult> = results
        .iter()
        .filter(|r| r.outcome != PostOutcome::Posted)
        .collect();
    if failed.is_empty() {
        return 0;
    }
    let code = |r: &BulkResult| r.error.as_ref().map_or(1, |e| e.code.exit_code());
    if failed
        .iter()
        .any(|r| r.outcome == PostOutcome::Ambiguous || code(r) == 7)
    {
        return 7;
    }
    failed
        .iter()
        .find(|r| r.outcome == PostOutcome::Error)
        .map_or(4, |r| code(r))
}

async fn bulk_post(ctx: &Ctx, targets: Targets, yes: bool, allow_stale: bool) -> CmdResult {
    let all = matches!(targets, Targets::All { .. });
    if !yes && (ctx.json || !should_prompt()) {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "posting to GitHub needs confirmation, and there is no terminal to ask on",
        )
        .with_hint("review them with `vett review show <id>`, then pass --yes"));
    }
    let runs = bulk_targets(ctx, targets).await?;
    if runs.is_empty() {
        if ctx.json {
            output::print_json(&BulkDoc {
                results: Vec::new(),
                not_attempted: Vec::new(),
                interrupted: false,
            });
        } else {
            out!("No drafted reviews to post.");
        }
        return Ok(());
    }
    let items: Vec<(&ReviewDto, &ReviewDraftDto)> = runs
        .iter()
        .filter_map(|r| Some((r, r.draft.as_ref()?)))
        .collect();
    if !ctx.json {
        output::emit_raw(&render_bulk_preview(&items, crate::style::color()));
    }
    if !yes {
        let n = items.len();
        let confirmed = dialoguer::Confirm::new()
            .with_prompt(format!(
                "Post {n} review{} to GitHub?",
                if n == 1 { "" } else { "s" }
            ))
            .default(false)
            .interact_opt()
            .ok()
            .flatten()
            .unwrap_or(false);
        if !confirmed {
            return Err(ErrorBody::new(ErrorCode::Refused, "not posted: declined"));
        }
    }
    let (results, interrupted) = post_each(ctx, &items, allow_stale).await?;
    let not_attempted: Vec<String> = items[results.len()..]
        .iter()
        .map(|(r, _)| r.id.clone())
        .collect();
    let code = if interrupted {
        ErrorCode::Interrupted.exit_code()
    } else {
        bulk_exit_code(&results)
    };
    if ctx.json {
        output::print_json(&BulkDoc {
            results,
            not_attempted,
            interrupted,
        });
    } else {
        report_summary(&results, &items[results.len()..], interrupted, all);
        open_posted(ctx, &items, &results).await;
    }
    output::set_exit_code(code);
    Ok(())
}

/// With `open_in_browser.after_review_post`, asks once (on a terminal only) whether to open
/// the posted pull requests.
async fn open_posted(ctx: &Ctx, items: &[(&ReviewDto, &ReviewDraftDto)], results: &[BulkResult]) {
    let mut urls: Vec<(String, Option<SettingsDto>)> = Vec::new();
    for (result, (run, _)) in results.iter().zip(items) {
        if result.outcome != PostOutcome::Posted {
            continue;
        }
        let settings = apps::settings(ctx, Some(&run.project_id)).await;
        if apps::flag(
            settings.as_ref(),
            "open_in_browser.after_review_post",
            false,
        ) {
            urls.push((run.url.clone(), settings));
        }
    }
    if urls.is_empty() || !should_prompt() {
        return;
    }
    let n = urls.len();
    let open = dialoguer::Confirm::new()
        .with_prompt(format!(
            "Open {n} pull request{} in the browser?",
            if n == 1 { "" } else { "s" }
        ))
        .default(false)
        .interact_opt()
        .ok()
        .flatten()
        .unwrap_or(false);
    if open {
        for (url, settings) in &urls {
            if let Err(e) = apps::open_url(settings.as_ref(), url) {
                eprintln!("warning: {e}");
            }
        }
    }
}

/// Posts `items` one after another, each expecting the draft that was shown, reporting each
/// as it ends. Ctrl-C only stops the batch before the next post: a post in flight is never
/// interrupted (it may be on GitHub already). Returns the results and whether it stopped.
async fn post_each(
    ctx: &Ctx,
    items: &[(&ReviewDto, &ReviewDraftDto)],
    allow_stale: bool,
) -> Result<(Vec<BulkResult>, bool), ErrorBody> {
    let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
        .map_err(|e| ErrorBody::internal(format!("cannot listen for Ctrl-C: {e}")))?;
    if !ctx.json {
        out!("");
    }
    let mut results: Vec<BulkResult> = Vec::with_capacity(items.len());
    for (run, draft) in items {
        if sigint.recv().now_or_never().is_some() {
            return Ok((results, true));
        }
        let result = post_one(ctx, run, draft, allow_stale).await;
        if !ctx.json {
            report_one(&result);
        }
        results.push(result);
    }
    Ok((results, false))
}

async fn post_one(
    ctx: &Ctx,
    run: &ReviewDto,
    draft: &ReviewDraftDto,
    allow_stale: bool,
) -> BulkResult {
    let mut result = BulkResult {
        id: run.id.clone(),
        pr: format!("{}#{}", run.repo, run.number),
        outcome: PostOutcome::Posted,
        url: None,
        error: None,
    };
    match ctx
        .client
        .post_review_expecting(&run.id, allow_stale, Some(draft))
        .await
    {
        Ok(posted) => result.url = Some(posted.url),
        Err(e) => {
            let body = ErrorBody::from(e);
            result.outcome = posting::classify_post_error(&body);
            let mut body = explain_post_error(body, &run.short_id, allow_stale);
            if result.outcome == PostOutcome::Stale && !allow_stale {
                body.hint = Some(format!(
                    "{}, or re-run the review with `vett review start {}#{}`",
                    body.hint.unwrap_or_default(),
                    run.repo,
                    run.number
                ));
            }
            result.error = Some(body);
        }
    }
    result
}

/// One line per review as it is posted; an ambiguous one also on stderr, loudly.
fn report_one(r: &BulkResult) {
    let detail = match (&r.url, &r.error) {
        (Some(url), _) => url.clone(),
        (None, Some(e)) => match &e.hint {
            Some(hint) => format!("{} ({hint})", e.message),
            None => e.message.clone(),
        },
        (None, None) => String::new(),
    };
    let label = match r.outcome {
        PostOutcome::Posted => "posted",
        PostOutcome::Stale => "stale, skipped",
        PostOutcome::Refused => "refused",
        PostOutcome::Ambiguous => "AMBIGUOUS",
        PostOutcome::Error => "error",
    };
    out!("  {label:<14} {}  {detail}", r.pr);
}

fn report_summary(
    results: &[BulkResult],
    left: &[(&ReviewDto, &ReviewDraftDto)],
    interrupted: bool,
    all: bool,
) {
    let count = |o: PostOutcome| results.iter().filter(|r| r.outcome == o).count();
    let total = results.len() + left.len();
    let mut line = format!("\nPosted {} of {total}", count(PostOutcome::Posted));
    let mut parts = Vec::new();
    for (o, what) in [
        (PostOutcome::Stale, "stale (skipped)"),
        (PostOutcome::Refused, "refused"),
        (PostOutcome::Ambiguous, "may already be posted"),
        (PostOutcome::Error, "failed"),
    ] {
        let n = count(o);
        if n > 0 {
            parts.push(format!("{n} {what}"));
        }
    }
    if !left.is_empty() {
        parts.push(format!("{} not attempted", left.len()));
    }
    if !parts.is_empty() {
        line.push_str(": ");
        line.push_str(&parts.join(", "));
    }
    line.push('.');
    out!("{line}");
    if count(PostOutcome::Stale) > 0 {
        out!(
            "Stale reviews were written for an older commit: post them anyway with `--allow-stale`, or re-run them."
        );
    }
    for r in results.iter().filter(|r| {
        r.outcome == PostOutcome::Ambiguous
            || r.error.as_ref().is_some_and(posting::is_posted_unrecorded)
    }) {
        let message = r.error.as_ref().map_or("", |e| e.message.as_str());
        eprintln!("\n{} ({}): {message}", r.pr, r.id);
        if let Some(hint) = r.error.as_ref().and_then(|e| e.hint.as_ref()) {
            eprintln!("  hint: {hint}");
        }
    }
    if interrupted {
        eprintln!(
            "\ninterrupted: stopped before posting {} more review(s){}",
            left.len(),
            if all {
                "; run it again to post the rest"
            } else {
                ""
            }
        );
        for (run, _) in left {
            eprintln!(
                "  not posted: {}#{} ({})",
                run.repo, run.number, run.short_id
            );
        }
    }
}

// ---- log ----

/// `vett review log --json`: the whole output as one document.
#[derive(Serialize)]
struct LogDoc {
    review: ReviewDto,
    data: String,
    next_offset: u64,
}

/// Makes a failed post's error say plainly when the review is, or may be, on GitHub already.
fn explain_post_error(mut body: ErrorBody, key: &str, allow_stale: bool) -> ErrorBody {
    if body.message.contains("may already be posted") {
        body.message = format!(
            "THE REVIEW MAY ALREADY BE POSTED. Do not post again before checking GitHub. ({})",
            body.message
        );
    } else if body.message.contains("already posted") {
        body.message = format!(
            "THE REVIEW IS ALREADY POSTED on GitHub. Do NOT post it again. ({})",
            body.message
        );
    } else if body.code == ErrorCode::Conflict && !allow_stale {
        body.hint = Some(match body.hint.take() {
            Some(h) => format!("{h}; or run `vett review post {key} --allow-stale`"),
            None => format!("run `vett review post {key} --allow-stale` to post anyway"),
        });
    }
    body
}

async fn next_chunk(ctx: &Ctx, id: &str, offset: u64) -> Result<ReviewLogDto, ErrorBody> {
    Ok(ctx
        .client
        .review_log(id, &ReviewLogParams { offset, max: None })
        .await?)
}

async fn log(ctx: &Ctx, key: &str, follow: bool) -> CmdResult {
    let run = ctx.client.review(key).await?;
    let mut offset = 0;
    let mut collected = String::new();
    loop {
        let chunk = next_chunk(ctx, &run.id, offset).await?;
        offset = chunk.next_offset;
        if ctx.json {
            collected.push_str(&chunk.data);
        } else {
            output::emit_raw(&chunk.data);
        }
        if chunk.data.is_empty() {
            if !follow || chunk.finished {
                break;
            }
            tokio::time::sleep(POLL).await;
        }
    }
    if ctx.json {
        let review = if follow {
            ctx.client.review(&run.id).await?
        } else {
            run
        };
        output::print_json(&LogDoc {
            review,
            data: collected,
            next_offset: offset,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(outcome: PostOutcome, code: Option<ErrorCode>) -> BulkResult {
        BulkResult {
            id: "id".into(),
            pr: "o/r#1".into(),
            outcome,
            url: None,
            error: code.map(|c| ErrorBody::new(c, "x")),
        }
    }

    #[test]
    fn bulk_exit_code_is_the_most_severe_outcome() {
        use ErrorCode::{Auth, Conflict, DaemonUnavailable, Internal, Refused, Unavailable};
        use PostOutcome::{Ambiguous, Error, Posted, Stale};
        let code = |rs: Vec<BulkResult>| bulk_exit_code(&rs);
        assert_eq!(code(vec![]), 0);
        assert_eq!(code(vec![result(Posted, None), result(Posted, None)]), 0);
        assert_eq!(
            code(vec![result(Posted, None), result(Stale, Some(Conflict))]),
            4
        );
        assert_eq!(code(vec![result(PostOutcome::Refused, Some(Refused))]), 4);
        assert_eq!(
            code(vec![
                result(Stale, Some(Conflict)),
                result(Error, Some(Auth)),
                result(Error, Some(Internal)),
            ]),
            5,
            "the first error"
        );
        assert_eq!(
            code(vec![
                result(Error, Some(DaemonUnavailable)),
                result(Ambiguous, Some(Unavailable)),
            ]),
            7
        );
        assert_eq!(
            code(vec![
                result(Stale, Some(Conflict)),
                result(Error, Some(Unavailable))
            ]),
            7
        );
    }

    #[test]
    fn a_recorded_failure_after_posting_says_it_is_posted() {
        let body = explain_post_error(
            ErrorBody::new(
                ErrorCode::Internal,
                "the review is already posted on GitHub (https://x/1) but vett could not \
                 record it (disk is full); do not post it again",
            ),
            "abcd",
            false,
        );
        assert!(
            body.message.starts_with("THE REVIEW IS ALREADY POSTED"),
            "{}",
            body.message
        );
        let maybe = explain_post_error(
            ErrorBody::new(ErrorCode::Unavailable, "the review may already be posted"),
            "abcd",
            false,
        );
        assert!(
            maybe
                .message
                .starts_with("THE REVIEW MAY ALREADY BE POSTED")
        );
    }
}
