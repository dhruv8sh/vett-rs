//! `vett pr create` and `vett issue create`: the daemon drafts (the agent writes what the flags
//! leave out), the user edits and confirms on a terminal, then the daemon creates it.

use std::fmt::Write as _;
use std::io::IsTerminal;
use std::path::Path;

use vett_api::{
    CreateIssueReq, CreatePrReq, ErrorBody, ErrorCode, IssueDraftReq, PrDraftReq, ReviewFindingRef,
};

use super::{CmdResult, apps, cwd};
use crate::cli::{AuthorArgs, IssueCommand, IssueCreateArgs, PrCommand, PrCreateArgs};
use crate::ctx::Ctx;
use crate::output;

pub async fn pr(ctx: &Ctx, command: PrCommand) -> CmdResult {
    match command {
        PrCommand::Create(args) => create_pr(ctx, args).await,
        PrCommand::Open(args) => super::item::open(ctx, vett_api::ItemKindDto::Pr, args).await,
        PrCommand::Ready(item) => super::item::set_draft(ctx, item, false).await,
        PrCommand::Draft(item) => super::item::set_draft(ctx, item, true).await,
        PrCommand::Merge(args) => super::item::merge(ctx, args).await,
        PrCommand::Label(args) => super::item::labels(ctx, vett_api::ItemKindDto::Pr, args).await,
        PrCommand::Milestone(args) => {
            super::item::milestone(ctx, vett_api::ItemKindDto::Pr, args).await
        }
        PrCommand::Status(args) => super::item::status(ctx, vett_api::ItemKindDto::Pr, args).await,
    }
}

pub async fn issue(ctx: &Ctx, command: IssueCommand) -> CmdResult {
    match command {
        IssueCommand::Create(args) => create_issue(ctx, *args).await,
        IssueCommand::Open(args) => {
            super::item::open(ctx, vett_api::ItemKindDto::Issue, args).await
        }
        IssueCommand::Label(args) => {
            super::item::labels(ctx, vett_api::ItemKindDto::Issue, args).await
        }
        IssueCommand::Milestone(args) => {
            super::item::milestone(ctx, vett_api::ItemKindDto::Issue, args).await
        }
        IssueCommand::Parent(args) => super::item::parent(ctx, args).await,
        IssueCommand::Block(args) => super::item::block(ctx, args).await,
        IssueCommand::Status(args) => {
            super::item::status(ctx, vett_api::ItemKindDto::Issue, args).await
        }
        IssueCommand::Graph(args) => super::issue_graph::graph(ctx, args).await,
        IssueCommand::Ready(args) => super::issue_graph::ready(ctx, args).await,
        IssueCommand::Plan(args) => super::issue_graph::plan(ctx, args).await,
    }
}

fn tty() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Without `--yes`, the draft must be reviewed on a terminal.
fn interactive(author: &AuthorArgs, what: &str) -> Result<bool, ErrorBody> {
    if author.yes {
        Ok(false)
    } else if tty() {
        Ok(true)
    } else {
        Err(ErrorBody::new(
            ErrorCode::Usage,
            format!("creating {what} needs a terminal to review the draft"),
        )
        .with_hint("pass --yes to create it as drafted (with --title and --body-file to write it yourself)"))
    }
}

fn read_body(file: Option<&Path>) -> Result<Option<String>, ErrorBody> {
    file.map(|f| {
        std::fs::read_to_string(f).map_err(|e| {
            ErrorBody::new(
                ErrorCode::Usage,
                format!("cannot read {}: {e}", f.display()),
            )
        })
    })
    .transpose()
}

/// The editor file: the title on the first line, a blank line, then the body.
pub fn to_file(title: &str, body: &str) -> String {
    format!("{title}\n\n{body}\n")
}

/// Splits an edited file back; `None` when the title was emptied.
pub fn from_file(text: &str) -> Option<(String, String)> {
    let mut lines = text.lines();
    let title = lines.next()?.trim().to_string();
    if title.is_empty() {
        return None;
    }
    let body = lines.collect::<Vec<_>>().join("\n").trim().to_string();
    Some((title, body))
}

/// Opens `title` and `body` in the user's editor and returns them as saved; `Invalid` when
/// the title was emptied.
pub async fn edit_draft(
    ctx: &Ctx,
    project: &str,
    title: &str,
    body: &str,
) -> Result<(String, String), ErrorBody> {
    let file = tempfile::Builder::new()
        .prefix("vett-draft-")
        .suffix(".md")
        .tempfile()
        .map_err(|e| ErrorBody::internal(format!("cannot create a temporary file: {e}")))?;
    std::fs::write(file.path(), to_file(title, body))
        .map_err(|e| ErrorBody::internal(format!("cannot write the draft: {e}")))?;
    super::review::edit_file(ctx, Some(project), file.path()).await?;
    let text = std::fs::read_to_string(file.path())
        .map_err(|e| ErrorBody::internal(format!("cannot read the draft: {e}")))?;
    from_file(&text).ok_or_else(|| {
        ErrorBody::new(
            ErrorCode::Invalid,
            "the title is empty; nothing was created",
        )
    })
}

fn confirm(question: &str) -> bool {
    dialoguer::Confirm::new()
        .with_prompt(question)
        .default(false)
        .interact_opt()
        .ok()
        .flatten()
        .unwrap_or(false)
}

fn cancelled() -> ErrorBody {
    ErrorBody::new(ErrorCode::Usage, "cancelled; nothing was created")
}

async fn open(ctx: &Ctx, project: &str, url: &str) {
    let settings = apps::settings(ctx, Some(project)).await;
    if let Err(e) = apps::open_url(settings.as_ref(), url) {
        eprintln!("warning: {e}");
    }
}

async fn create_pr(ctx: &Ctx, args: PrCreateArgs) -> CmdResult {
    let ask = interactive(&args.author, "a pull request")?;
    let body = read_body(args.body_file.as_deref())?;
    let project = args.project.as_deref();
    let draft = ctx
        .client
        .pr_draft(
            &args.task,
            project,
            &PrDraftReq {
                base: args.base.clone(),
                title: args.title.clone(),
                body,
                agent: args.author.agent.clone(),
                model: args.author.model.clone(),
                effort: args.author.effort.clone(),
                force_over_cap: args.author.force_over_cap,
            },
        )
        .await?;
    let (title, body) = if ask {
        edit_draft(ctx, &draft.task.project_id, &draft.title, &draft.body).await?
    } else {
        (draft.title.clone(), draft.body.clone())
    };
    let (mut milestone, mut labels) = (None, Vec::new());
    if let Some(issue) = &draft.issue
        && (issue.milestone.is_some() || !issue.labels.is_empty())
    {
        let what = describe(issue.milestone.as_deref(), &issue.labels);
        if !ask || confirm(&format!("Copy {what} from #{}?", issue.number)) {
            milestone = issue.milestone.clone();
            labels = issue.labels.clone();
        }
    }
    if ask {
        eprintln!(
            "{}: {} <- {}{}\n\n{title}\n\n{body}\n",
            draft.repo,
            draft.base,
            draft.head,
            if args.draft { " (draft)" } else { "" }
        );
        if !confirm("Push the branch and open this pull request?") {
            return Err(cancelled());
        }
    }
    let created = ctx
        .client
        .create_pr(
            &args.task,
            project,
            &CreatePrReq {
                base: Some(draft.base.clone()),
                title,
                body,
                draft: args.draft,
                milestone,
                labels,
            },
        )
        .await?;
    for w in &created.warnings {
        eprintln!("warning: {w}");
    }
    if ctx.json {
        output::print_json(&created);
    } else {
        out!(
            "Opened #{} {} ({} <- {}, pushed to {})",
            created.number,
            created.url,
            created.base,
            created.head,
            created.remote
        );
    }
    if created.open_in_browser {
        open(ctx, &created.task.project_id, &created.url).await;
    }
    Ok(())
}

fn describe(milestone: Option<&str>, labels: &[String]) -> String {
    let mut parts = Vec::new();
    if let Some(m) = milestone {
        parts.push(format!("milestone {m}"));
    }
    if !labels.is_empty() {
        parts.push(format!("labels {}", labels.join(", ")));
    }
    parts.join(" and ")
}

async fn create_issue(ctx: &Ctx, args: IssueCreateArgs) -> CmdResult {
    let ask = interactive(&args.author, "an issue")?;
    let body = read_body(args.body_file.as_deref())?;
    let here = cwd()?.display().to_string();
    let from_review = args
        .from_review
        .clone()
        .zip(args.comment)
        .map(|(review, comment)| ReviewFindingRef { review, comment });
    let draft = ctx
        .client
        .issue_draft(&IssueDraftReq {
            project: args.project.clone(),
            cwd: Some(here),
            description: args.description.clone(),
            from_review,
            milestone: args.milestone.clone(),
            title: args.title.clone(),
            body,
            agent: args.author.agent.clone(),
            model: args.author.model.clone(),
            effort: args.author.effort.clone(),
            force_over_cap: args.author.force_over_cap,
        })
        .await?;
    let (title, body) = if ask {
        edit_draft(ctx, &draft.project_id, &draft.title, &draft.body).await?
    } else {
        (draft.title.clone(), draft.body.clone())
    };
    if ask {
        let mut extra = describe(args.milestone.as_deref(), &args.labels);
        if let Some(s) = &args.status {
            extra.push_str(" status ");
            extra.push_str(s);
        }
        if let Some(p) = args.parent {
            let _ = write!(extra, " parent #{p}");
        }
        for b in &args.blocked_by {
            let _ = write!(extra, " blocked by #{b}");
        }
        eprintln!("{}: {extra}\n\n{title}\n\n{body}\n", draft.repo);
        if !confirm("Create this issue?") {
            return Err(cancelled());
        }
    }
    let created = ctx
        .client
        .create_issue(&CreateIssueReq {
            project: Some(draft.project_id.clone()),
            cwd: None,
            title,
            body,
            milestone: args.milestone,
            labels: args.labels,
            status: args.status,
            parent: args.parent,
            blocked_by: args.blocked_by,
        })
        .await?;
    if let Some(error) = created.board.as_ref().and_then(|b| b.error.as_ref()) {
        eprintln!("warning: not added to the board: {error}");
    }
    if let Some(p) = &created.parent
        && let Some(error) = &p.error
    {
        eprintln!("warning: not made a sub-issue of #{}: {error}", p.number);
    }
    for b in &created.blocked_by {
        if let Some(error) = &b.error {
            eprintln!("warning: not marked blocked by #{}: {error}", b.number);
        }
    }
    if ctx.json {
        output::print_json(&created);
    } else {
        out!("Opened #{} {}", created.number, created.url);
    }
    if created.open_in_browser {
        open(ctx, &created.project_id, &created.url).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_editor_file_round_trips() {
        let text = to_file("Fix it", "Body\n\nCloses #4");
        assert_eq!(
            from_file(&text),
            Some(("Fix it".into(), "Body\n\nCloses #4".into()))
        );
        assert_eq!(from_file("\n\nbody"), None);
    }

    #[test]
    fn describe_names_what_is_copied() {
        assert_eq!(
            describe(Some("v2"), &["bug".into(), "ui".into()]),
            "milestone v2 and labels bug, ui"
        );
        assert_eq!(describe(None, &[]), "");
    }
}
