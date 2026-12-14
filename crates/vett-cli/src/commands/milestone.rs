//! `vett milestone ...`: list, show, create, edit, close, reopen, delete and roll a
//! project's milestones, create the next version, and draft release notes.

use std::io::IsTerminal;

use clap::{Args, Subcommand, ValueEnum};
use vett_api::{
    BumpDto, CloseMilestoneReq, CreateMilestoneReq, DraftReleaseReq, EditMilestoneReq, ErrorBody,
    ErrorCode, ForgeItemDto, ForgeMetaParams, ItemKindDto, ItemStateDto, MilestoneDetailDto,
    MilestoneDto, MilestoneRefReq, MilestoneRollDto, MilestoneStateDto, NextMilestoneParams,
    ReleaseNotesDto, ReleaseNotesReq, RollMilestoneReq, ScopeParam,
};

use super::CmdResult;
use crate::ctx::Ctx;
use crate::output;

pub const MILESTONE_HELP: &str = "\
A milestone is named by its title, or by its number (`7` or `#7`). With `milestones.semver`
on (`vett config set milestones.semver true`), titles must be versions: `0.5.0` is written
`v0.5.0`. Moving items (`roll`, `close --roll-to`) and deleting ask first; --yes skips that.";

#[derive(Debug, Subcommand)]
pub enum MilestoneCommand {
    /// Every milestone of the project, open and closed, with progress and due date
    List(ProjectArg),
    /// A milestone's progress and its open issues and pull requests
    Show(MilestoneRef),
    /// Create a milestone
    Create(CreateArgs),
    /// Change a milestone's title, description or due date
    Edit(EditArgs),
    /// Close a milestone; refused while items are open, unless --roll-to or --force
    Close(CloseArgs),
    /// Reopen a closed milestone
    Reopen(MilestoneRef),
    /// Delete a milestone (its items are left in no milestone)
    Delete(ConfirmedRef),
    /// Create the milestone of the next version after the latest one
    Next(NextArgs),
    /// Move the open issues and pull requests of one milestone to another
    Roll(RollArgs),
    /// Draft release notes from the closed issues and merged pull requests (agent); edit
    /// them, then print them or write them to a file; --release also makes a draft GitHub
    /// release of them (asks first)
    Notes(NotesArgs),
}

#[derive(Debug, Args)]
pub struct ProjectArg {
    /// Project (name, id, root path or owner/repo); default: the current directory's
    #[arg(long)]
    pub project: Option<String>,
}

#[derive(Debug, Args)]
pub struct MilestoneRef {
    /// Title or number
    pub milestone: String,
    #[command(flatten)]
    pub project: ProjectArg,
}

#[derive(Debug, Args)]
pub struct ConfirmedRef {
    #[command(flatten)]
    pub milestone: MilestoneRef,
    /// Do not ask
    #[arg(long, short)]
    pub yes: bool,
}

#[derive(Debug, Args)]
pub struct CreateArgs {
    /// Title (a version like v0.5.0 when `milestones.semver` is on)
    pub title: String,
    #[arg(long)]
    pub description: Option<String>,
    /// Due date: YYYY-MM-DD or an RFC 3339 time
    #[arg(long, value_name = "DATE")]
    pub due: Option<String>,
    #[command(flatten)]
    pub project: ProjectArg,
}

#[derive(Debug, Args)]
pub struct EditArgs {
    #[command(flatten)]
    pub milestone: MilestoneRef,
    /// New title
    #[arg(long)]
    pub title: Option<String>,
    #[arg(long)]
    pub description: Option<String>,
    /// Due date: YYYY-MM-DD or an RFC 3339 time
    #[arg(long, value_name = "DATE", conflicts_with = "no_due")]
    pub due: Option<String>,
    /// Remove the due date
    #[arg(long)]
    pub no_due: bool,
}

#[derive(Debug, Args)]
pub struct CloseArgs {
    #[command(flatten)]
    pub milestone: MilestoneRef,
    /// Move the open items to this milestone first (asks first)
    #[arg(long, value_name = "MILESTONE", conflicts_with = "force")]
    pub roll_to: Option<String>,
    /// Close even with open items, leaving them where they are
    #[arg(long)]
    pub force: bool,
    /// Do not ask before moving items
    #[arg(long, short)]
    pub yes: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum BumpArg {
    Major,
    Minor,
    Patch,
}

#[derive(Debug, Args)]
pub struct NextArgs {
    /// Which part of the latest version to raise
    #[arg(value_enum, default_value = "minor")]
    pub bump: BumpArg,
    #[arg(long)]
    pub description: Option<String>,
    /// Due date: YYYY-MM-DD or an RFC 3339 time
    #[arg(long, value_name = "DATE")]
    pub due: Option<String>,
    /// Only print the proposed version
    #[arg(long, conflicts_with = "yes")]
    pub dry_run: bool,
    /// Create it without asking
    #[arg(long, short)]
    pub yes: bool,
    #[command(flatten)]
    pub project: ProjectArg,
}

#[derive(Debug, Args)]
pub struct RollArgs {
    /// The milestone to move items out of
    pub from: String,
    /// The open milestone to move them to
    pub to: String,
    /// Only list what would move
    #[arg(long, conflicts_with = "yes")]
    pub dry_run: bool,
    /// Move without asking
    #[arg(long, short)]
    pub yes: bool,
    #[command(flatten)]
    pub project: ProjectArg,
}

#[derive(Debug, Args)]
pub struct NotesArgs {
    #[command(flatten)]
    pub milestone: MilestoneRef,
    /// Write the notes to this file (asks before replacing one) instead of printing them
    #[arg(long, short, value_name = "FILE")]
    pub output: Option<std::path::PathBuf>,
    /// The agent: `claude` or `codex`
    #[arg(long, value_name = "AGENT", value_parser = clap::builder::PossibleValuesParser::new(["claude", "codex"]))]
    pub agent: Option<String>,
    /// The model (default: the project's `agent.pr_issue.model`)
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,
    /// Effort level (default: the project's `agent.pr_issue.effort`)
    #[arg(long, value_name = "LEVEL", value_parser = clap::builder::PossibleValuesParser::new(crate::cli::EFFORTS))]
    pub effort: Option<String>,
    /// Also create a *draft* GitHub release tagged with the milestone's title, with the
    /// edited notes (asks first; nothing is published)
    #[arg(long)]
    pub release: bool,
    /// Do not open the editor or ask: take the draft as written
    #[arg(long, short)]
    pub yes: bool,
    /// Run the agent even past `cost.daily_cap_usd` (otherwise refused with exit 4)
    #[arg(long)]
    pub force_over_cap: bool,
}

pub async fn run(ctx: &Ctx, command: MilestoneCommand) -> CmdResult {
    match command {
        MilestoneCommand::List(p) => list(ctx, p).await,
        MilestoneCommand::Show(m) => show(ctx, m).await,
        MilestoneCommand::Create(a) => create(ctx, a).await,
        MilestoneCommand::Edit(a) => edit(ctx, a).await,
        MilestoneCommand::Close(a) => close(ctx, a).await,
        MilestoneCommand::Reopen(m) => {
            let req = reference(ctx, &m).await?;
            let done = ctx.client.reopen_milestone(&req).await?;
            report(ctx, "Reopened", &done);
            Ok(())
        }
        MilestoneCommand::Delete(a) => delete(ctx, a).await,
        MilestoneCommand::Next(a) => next(ctx, a).await,
        MilestoneCommand::Roll(a) => roll(ctx, a).await,
        MilestoneCommand::Notes(a) => notes(ctx, a).await,
    }
}

/// `owner/repo` of `--project`, else of the current directory's project.
async fn repo(ctx: &Ctx, project: &ProjectArg) -> Result<String, ErrorBody> {
    let selector = match &project.project {
        Some(p) => p.clone(),
        None => super::review::current_project(ctx).await?,
    };
    Ok(super::review::find_project(ctx, &selector).await?.repo)
}

async fn reference(ctx: &Ctx, m: &MilestoneRef) -> Result<MilestoneRefReq, ErrorBody> {
    Ok(MilestoneRefReq {
        repo: repo(ctx, &m.project).await?,
        milestone: m.milestone.clone(),
    })
}

/// `YYYY-MM-DD` as noon UTC that day (so it is that day in every time zone GitHub shows it
/// in), or an RFC 3339 time as is.
pub fn due_date(text: &str) -> Result<String, ErrorBody> {
    if text.len() == 10
        && let Ok(date) = text.parse::<jiff::civil::Date>()
    {
        return Ok(format!("{date}T12:00:00Z"));
    }
    text.parse::<jiff::Timestamp>()
        .map(|t| t.to_string())
        .map_err(|_| {
            ErrorBody::new(
                ErrorCode::Usage,
                format!("`{text}` is not a date: use YYYY-MM-DD"),
            )
        })
}

/// Whether to go ahead: `true` with --yes, else the answer on a terminal; a usage error
/// without one.
fn approved(yes: bool, question: &str) -> Result<bool, ErrorBody> {
    if yes {
        return Ok(true);
    }
    if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        return Err(
            ErrorBody::new(ErrorCode::Usage, "this needs a terminal to confirm")
                .with_hint("pass --yes"),
        );
    }
    Ok(dialoguer::Confirm::new()
        .with_prompt(question)
        .default(false)
        .interact_opt()
        .ok()
        .flatten()
        .unwrap_or(false))
}

fn cancelled() -> ErrorBody {
    ErrorBody::new(ErrorCode::Usage, "cancelled; nothing was changed")
}

async fn list(ctx: &Ctx, project: ProjectArg) -> CmdResult {
    let params = ForgeMetaParams {
        scope: ScopeParam::All,
        cwd: None,
        project: None,
        repo: Some(repo(ctx, &project).await?),
        projects: None,
    };
    let list = ctx.client.milestones(&params).await?;
    output::milestones(ctx.json, &list);
    Ok(())
}

async fn show(ctx: &Ctx, m: MilestoneRef) -> CmdResult {
    let req = reference(ctx, &m).await?;
    let detail = ctx.client.milestone(&req).await?;
    if ctx.json {
        output::print_json(&detail);
    } else {
        print_detail(&detail);
    }
    Ok(())
}

async fn create(ctx: &Ctx, a: CreateArgs) -> CmdResult {
    let req = CreateMilestoneReq {
        repo: repo(ctx, &a.project).await?,
        title: a.title,
        description: a.description.unwrap_or_default(),
        due_on: a.due.as_deref().map(due_date).transpose()?,
    };
    let made = ctx.client.create_milestone(&req).await?;
    report(ctx, "Created", &made);
    Ok(())
}

async fn edit(ctx: &Ctx, a: EditArgs) -> CmdResult {
    if a.title.is_none() && a.description.is_none() && a.due.is_none() && !a.no_due {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "nothing to change: pass --title, --description, --due or --no-due",
        ));
    }
    let r = reference(ctx, &a.milestone).await?;
    let req = EditMilestoneReq {
        repo: r.repo,
        milestone: r.milestone,
        title: a.title,
        description: a.description,
        due_on: a.due.as_deref().map(due_date).transpose()?,
        clear_due: a.no_due,
    };
    let done = ctx.client.edit_milestone(&req).await?;
    report(ctx, "Updated", &done);
    Ok(())
}

async fn close(ctx: &Ctx, a: CloseArgs) -> CmdResult {
    let r = reference(ctx, &a.milestone).await?;
    // Roll first, with the confirmation, then close (refused if items appeared meanwhile).
    let rolled = match &a.roll_to {
        Some(to) => roll_confirmed(ctx, &r.repo, &r.milestone, to, a.yes).await?,
        None => None,
    };
    let req = CloseMilestoneReq {
        repo: r.repo,
        milestone: r.milestone,
        roll_to: None,
        force: a.force,
    };
    let mut closed = ctx.client.close_milestone(&req).await?;
    closed.rolled = rolled;
    if ctx.json {
        output::print_json(&closed);
    } else {
        out!("Closed {}", describe(&closed.milestone));
    }
    Ok(())
}

async fn delete(ctx: &Ctx, a: ConfirmedRef) -> CmdResult {
    let req = reference(ctx, &a.milestone).await?;
    let detail = ctx.client.milestone(&req).await?;
    let m = &detail.milestone;
    let question = format!(
        "Delete milestone {} of {} ({} open, {} closed items are left in no milestone)?",
        m.title, m.repo, m.open_issues, m.closed_issues
    );
    if !approved(a.yes, &question)? {
        return Err(cancelled());
    }
    let gone = ctx.client.delete_milestone(&req).await?;
    report(ctx, "Deleted", &gone);
    Ok(())
}

async fn next(ctx: &Ctx, a: NextArgs) -> CmdResult {
    let repo = repo(ctx, &a.project).await?;
    let bump = match a.bump {
        BumpArg::Major => BumpDto::Major,
        BumpArg::Minor => BumpDto::Minor,
        BumpArg::Patch => BumpDto::Patch,
    };
    let due_on = a.due.as_deref().map(due_date).transpose()?;
    let proposed = ctx
        .client
        .next_milestone(&NextMilestoneParams {
            repo: repo.clone(),
            bump,
        })
        .await?;
    if a.dry_run {
        if ctx.json {
            output::print_json(&proposed);
        } else {
            out!("{}", proposed.version);
        }
        return Ok(());
    }
    if !approved(
        a.yes,
        &format!("Create milestone {} in {repo}?", proposed.version),
    )? {
        return Err(cancelled());
    }
    let req = CreateMilestoneReq {
        repo,
        title: proposed.version,
        description: a.description.unwrap_or_default(),
        due_on,
    };
    let made = ctx.client.create_milestone(&req).await?;
    report(ctx, "Created", &made);
    Ok(())
}

async fn roll(ctx: &Ctx, a: RollArgs) -> CmdResult {
    let repo = repo(ctx, &a.project).await?;
    if a.dry_run {
        let plan = plan(ctx, &repo, &a.from, &a.to).await?;
        if ctx.json {
            output::print_json(&plan);
        } else {
            print_plan(&plan);
        }
        return Ok(());
    }
    let done = roll_confirmed(ctx, &repo, &a.from, &a.to, a.yes).await?;
    if ctx.json {
        output::print_json(&done);
    } else if let Some(done) = done {
        out!(
            "Moved {} from {} to {}",
            items(done.items.len()),
            done.from.title,
            done.to.title
        );
    }
    Ok(())
}

async fn plan(ctx: &Ctx, repo: &str, from: &str, to: &str) -> Result<MilestoneRollDto, ErrorBody> {
    Ok(ctx
        .client
        .roll_milestone(&RollMilestoneReq {
            repo: repo.to_string(),
            from: from.to_string(),
            to: to.to_string(),
            only: None,
            dry_run: true,
        })
        .await?)
}

/// Lists the open items of `from`, asks (unless `yes`), then moves exactly those to `to`.
/// `None` when there was nothing to move.
async fn roll_confirmed(
    ctx: &Ctx,
    repo: &str,
    from: &str,
    to: &str,
    yes: bool,
) -> Result<Option<MilestoneRollDto>, ErrorBody> {
    let plan = plan(ctx, repo, from, to).await?;
    if plan.items.is_empty() {
        if !ctx.json {
            out!("{} has no open items to move", plan.from.title);
        }
        return Ok(None);
    }
    if !yes {
        print_plan_to_stderr(&plan);
    }
    let question = format!(
        "Move these {} from {} to {}?",
        items(plan.items.len()),
        plan.from.title,
        plan.to.title
    );
    if !approved(yes, &question)? {
        return Err(cancelled());
    }
    let only = plan.items.iter().map(|i| i.number).collect();
    let done = ctx
        .client
        .roll_milestone(&RollMilestoneReq {
            repo: repo.to_string(),
            from: from.to_string(),
            to: to.to_string(),
            only: Some(only),
            dry_run: false,
        })
        .await?;
    Ok(Some(done))
}

/// The agent drafts; on a terminal (without --yes) the draft opens in the editor; then the
/// notes are printed, or written to --output once confirmed. With --release (once
/// confirmed) they also become a draft release; otherwise nothing goes to the forge.
async fn notes(ctx: &Ctx, a: NotesArgs) -> CmdResult {
    // The editor needs the terminal: stdout too, unless the notes go to a file.
    let edit = !a.yes
        && std::io::stdin().is_terminal()
        && std::io::stderr().is_terminal()
        && (a.output.is_some() || std::io::stdout().is_terminal());
    let r = reference(ctx, &a.milestone).await?;
    let draft = ctx
        .client
        .release_notes(&ReleaseNotesReq {
            repo: r.repo.clone(),
            milestone: r.milestone.clone(),
            agent: a.agent,
            model: a.model,
            effort: a.effort,
            force_over_cap: a.force_over_cap,
        })
        .await?;
    let (title, body) = if edit {
        super::author::edit_draft(ctx, &draft.project_id, &draft.title, &draft.body).await?
    } else {
        (draft.title.clone(), draft.body.clone())
    };
    let text = super::author::to_file(&title, &body);
    // Ask before anything is written, so a refusal leaves no half-done state.
    let release = if a.release {
        if !a.yes {
            eprintln!("{}", text.trim_end());
        }
        let question = format!(
            "Create a draft GitHub release {} of {} with these notes?",
            draft.milestone, draft.repo
        );
        if !approved(a.yes, &question)? {
            return Err(ErrorBody::new(
                ErrorCode::Usage,
                "cancelled; no release was made",
            ));
        }
        Some(
            ctx.client
                .draft_release(&DraftReleaseReq {
                    repo: r.repo,
                    milestone: r.milestone,
                    name: title.clone(),
                    body: body.clone(),
                })
                .await?,
        )
    } else {
        None
    };
    if let Some(rel) = &release
        && !ctx.json
    {
        eprintln!("Created draft release {}: {}", rel.tag, rel.url);
    }
    match &a.output {
        Some(path) => {
            if path.exists() && !approved(a.yes, &format!("Replace {}?", path.display()))? {
                return Err(ErrorBody::new(
                    ErrorCode::Usage,
                    "cancelled; nothing was written",
                ));
            }
            std::fs::write(path, &text).map_err(|e| {
                ErrorBody::new(
                    ErrorCode::Usage,
                    format!("cannot write {}: {e}", path.display()),
                )
            })?;
            if ctx.json {
                output::print_json(&ReleaseNotesDto {
                    title,
                    body,
                    release,
                    ..draft
                });
            } else {
                out!(
                    "Wrote the notes of {} ({} issues, {} pull requests) to {}",
                    draft.milestone,
                    draft.issues.len(),
                    draft.pull_requests.len(),
                    path.display()
                );
            }
        }
        None if ctx.json => output::print_json(&ReleaseNotesDto {
            title,
            body,
            release,
            ..draft
        }),
        None => out!("{}", text.trim_end()),
    }
    Ok(())
}

fn items(n: usize) -> String {
    format!("{n} item{}", if n == 1 { "" } else { "s" })
}

fn report(ctx: &Ctx, verb: &str, m: &MilestoneDto) {
    if ctx.json {
        output::print_json(m);
    } else {
        out!("{verb} {}", describe(m));
    }
}

fn describe(m: &MilestoneDto) -> String {
    format!(
        "milestone {} (#{}) of {}: {}",
        m.title, m.number, m.repo, m.url
    )
}

fn item_line(i: &ForgeItemDto) -> String {
    let kind = match i.kind {
        ItemKindDto::Issue => "issue",
        ItemKindDto::Pr => "pr",
    };
    let state = match i.state {
        ItemStateDto::Open => "",
        ItemStateDto::Closed => " (closed)",
        ItemStateDto::Merged => " (merged)",
    };
    let labels = if i.labels.is_empty() {
        String::new()
    } else {
        format!("  [{}]", i.labels.join(", "))
    };
    format!(
        "  {kind:<5} #{:<6} {}{state}{labels}",
        i.number,
        output::truncate(&i.title, 70)
    )
}

fn plan_lines(plan: &MilestoneRollDto) -> Vec<String> {
    let mut lines = vec![format!(
        "{} open in {} would move to {}:",
        items(plan.items.len()),
        plan.from.title,
        plan.to.title
    )];
    lines.extend(plan.items.iter().map(item_line));
    lines
}

fn print_plan(plan: &MilestoneRollDto) {
    if plan.items.is_empty() {
        out!("{} has no open items to move", plan.from.title);
        return;
    }
    for line in plan_lines(plan) {
        out!("{line}");
    }
}

/// The confirmation's list goes to stderr, with the question, so stdout stays the result.
fn print_plan_to_stderr(plan: &MilestoneRollDto) {
    for line in plan_lines(plan) {
        eprintln!("{line}");
    }
}

fn print_detail(d: &MilestoneDetailDto) {
    let m = &d.milestone;
    let state = match m.state {
        MilestoneStateDto::Open => "open",
        MilestoneStateDto::Closed => "closed",
    };
    out!("{} (#{}) of {}  {state}", m.title, m.number, m.repo);
    if !m.description.is_empty() {
        out!("{}", m.description);
    }
    out!(
        "Progress: {}% done, {} open, {} closed; {} open P0/P1",
        m.percent_complete,
        m.open_issues,
        m.closed_issues,
        d.open_high_priority
    );
    let due = m
        .due_on
        .as_deref()
        .map_or("none", |d| d.get(..10).unwrap_or(d));
    out!("Due: {due}");
    out!("{}", m.url);
    if d.open_items.is_empty() {
        out!("No open items.");
    } else {
        out!("Open items:");
        for i in &d.open_items {
            out!("{}", item_line(i));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::due_date;

    #[test]
    fn due_dates_are_noon_utc_or_given_times() {
        assert_eq!(due_date("2027-01-31").unwrap(), "2027-01-31T12:00:00Z");
        assert_eq!(
            due_date("2027-01-31T08:00:00Z").unwrap(),
            "2027-01-31T08:00:00Z"
        );
        assert!(due_date("31/01/2027").is_err());
        assert!(due_date("2027-02-30").is_err());
    }
}
