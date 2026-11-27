use std::io::IsTerminal;
use std::process::Command as Process;
use std::time::Duration;

use serde::Serialize;
use trd_api::{
    ErrorBody, ErrorCode, GuideSelectionDto, ListDto, ProjectDto, RegisterProjectReq,
    ReviewDraftDto, ReviewDto, ReviewListParams, ReviewLogDto, ReviewLogParams, ReviewPrRef,
    ReviewRequestDto, StartReviewsRequest, routes,
};

use super::review_guide::{self, GuideFlag};
use super::{CmdResult, cwd};
use crate::cli::{ReviewCommand, ReviewStartArgs};
use crate::ctx::Ctx;
use crate::output;
use crate::review_fmt::{
    draft_from_toml, draft_to_toml, is_deduplicated, parse_pr_ref, render_post_preview,
    render_review_styled,
};

const POLL: Duration = Duration::from_millis(200);

pub async fn run(ctx: &Ctx, command: ReviewCommand) -> CmdResult {
    match command {
        ReviewCommand::Requests { project } => {
            let list: ListDto<ReviewRequestDto> =
                ctx.client.review_requests(project.as_deref()).await?;
            output::review_requests(ctx.json, &list);
        }
        ReviewCommand::Start(args) => start(ctx, args).await?,
        ReviewCommand::List { state, limit } => {
            let runs = ctx
                .client
                .reviews(&ReviewListParams {
                    state: (!state.is_empty()).then(|| state.join(",")),
                    limit,
                })
                .await?;
            output::reviews(ctx.json, &runs, |_| false);
        }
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
            yes,
            allow_stale,
        } => post(ctx, &review, yes, allow_stale).await?,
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
        ReviewCommand::Log { review, follow } => log(ctx, &review, follow).await?,
        ReviewCommand::Guide(args) => review_guide::run(ctx, args).await?,
    }
    Ok(())
}

// ---- start ----

/// The project of the current directory, registered on first use like `trd list` does.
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
        effort: Some(args.effort.as_str().to_string()),
        ..Default::default()
    };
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
                "pull requests are reviewed in registered projects: run `trd project add` inside the repository"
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
        "Started {}, deduplicated {existing}. Follow with `trd review log <id> -f`, then `trd review show <id>`.",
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

/// `$VISUAL`, then `$EDITOR`, then `vi`; empty values count as unset.
fn configured_editor() -> Option<String> {
    ["VISUAL", "EDITOR"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .find(|v| !v.trim().is_empty())
}

fn editor() -> String {
    configured_editor().unwrap_or_else(|| "vi".to_string())
}

fn run_editor(path: &std::path::Path) -> Result<(), ErrorBody> {
    let editor = editor();
    // Through `sh` so that `EDITOR="code -w"` works, as git does.
    let status = Process::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$@\""))
        .arg("trd-editor")
        .arg(path)
        .status()
        .map_err(|e| {
            ErrorBody::internal(format!("cannot run the editor `{editor}`: {e}"))
                .with_hint("set $VISUAL or $EDITOR")
        })?;
    if status.success() {
        Ok(())
    } else {
        Err(ErrorBody::internal(format!(
            "the editor `{editor}` failed ({status}); nothing was saved"
        ))
        .with_hint("set $VISUAL or $EDITOR"))
    }
}

/// Keeps `file` (the user's edits) so a failed save is not lost, and says where. The file is
/// unique and private (0600); it is only reported once it exists.
fn keep_copy(file: tempfile::NamedTempFile) -> String {
    let text = std::fs::read_to_string(file.path()).unwrap_or_default();
    match file.keep() {
        Ok((_, path)) => format!("your edited file is kept at {}", path.display()),
        Err(e) => {
            eprintln!("trd: cannot keep the edited file ({e}); its content follows:\n{text}");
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
    if ctx.json && !std::io::stdin().is_terminal() && configured_editor().is_none() {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "no terminal and no $VISUAL or $EDITOR to edit the draft with",
        )
        .with_hint("set $EDITOR to a command that edits the file, or run on a terminal"));
    }
    let text = draft_to_toml(&original);
    let mut file = tempfile::Builder::new()
        .prefix(&format!("trd-review-{}-", run.short_id))
        .suffix(".toml")
        .tempfile()
        .map_err(|e| ErrorBody::internal(format!("cannot create a temporary file: {e}")))?;
    std::io::Write::write_all(&mut file, text.as_bytes())
        .map_err(|e| ErrorBody::internal(format!("cannot write the temporary file: {e}")))?;
    let path = file.path().to_path_buf();
    // The editor may block on its own, so keep it off the async runtime's threads.
    let ran = tokio::task::spawn_blocking(move || run_editor(&path))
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
            .with_hint(format!("{kept}; fix it and run `trd review edit` again")));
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
                "review it with `trd review show {}`, then pass --yes",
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
    Ok(())
}

// ---- log ----

/// `trd review log --json`: the whole output as one document.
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
            Some(h) => format!("{h}; or run `trd review post {key} --allow-stale`"),
            None => format!("run `trd review post {key} --allow-stale` to post anyway"),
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

    #[test]
    fn a_recorded_failure_after_posting_says_it_is_posted() {
        let body = explain_post_error(
            ErrorBody::new(
                ErrorCode::Internal,
                "the review is already posted on GitHub (https://x/1) but trd could not \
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
