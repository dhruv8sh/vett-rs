mod apps;
mod author;
mod branch;
mod build;
mod config;
mod cost;
pub mod daemon;
mod device;
mod doctor;
mod events;
mod gh;
mod gui;
mod issue_graph;
mod item;
mod journal;
mod label;
mod launch;
mod launcher;
mod list;
pub mod milestone;
mod notify;
mod package;
mod profile;
mod project;
mod registry;
mod review;
mod review_guide;
mod run;
mod selection_args;
mod session;
pub mod setup;
mod status;
mod task;
mod tui;
pub mod update;
pub mod workflow;
mod worktree;

pub use selection_args::SelectionArgs;
use vett_api::{ErrorBody, ErrorCode, ProjectDto, routes};

use crate::cli::Command;
use crate::ctx::Ctx;

pub type CmdResult = Result<(), ErrorBody>;

/// Runs `command` (`main` turns a bare `vett` into `Tui` or a usage error first).
pub async fn dispatch(json: bool, command: Command) -> CmdResult {
    let ctx = Ctx::new(json)?;
    // The TUI and GUI check/sync the daemon version before opening.
    let check_version = !matches!(
        command,
        Command::Daemon(_)
            | Command::Stop { .. }
            | Command::Tui
            | Command::Gui(_)
            | Command::Update(_)
            | Command::Doctor(_)
    );
    let result = match command {
        Command::Daemon(args) => daemon::run(&ctx, args).await,
        Command::Stop { force } => {
            daemon::run(
                &ctx,
                crate::cli::DaemonArgs {
                    command: Some(crate::cli::DaemonCommand::Stop { force }),
                    detach: false,
                },
            )
            .await
        }
        Command::Status => status::run(&ctx).await,
        Command::Package { command } => package::run(&ctx, command).await,
        Command::Profile { command } => profile::run(&ctx, command).await,
        Command::Project { command } => project::run(&ctx, command).await,
        Command::List(args) => list::run(&ctx, args).await,
        Command::Launcher { command } => launcher::run(&ctx, command).await,
        Command::Setup(args) => setup::run(&ctx, args).await,
        Command::Doctor(args) => doctor::run(&ctx, args).await,
        Command::Task { command } => task::run(&ctx, command).await,
        Command::Worktree { command } => worktree::run(&ctx, command).await,
        Command::Session { command } => session::run(&ctx, command).await,
        Command::Workflow { command } => workflow::run(&ctx, command).await,
        Command::Branch { command } => branch::run(&ctx, command).await,
        Command::Build { command } => build::run(&ctx, command).await,
        Command::Config { command } => config::run(&ctx, command).await,
        Command::Review { command } => review::run(&ctx, command).await,
        Command::Events { after, kinds } => events::run(&ctx, after, &kinds).await,
        Command::Pr { command } => author::pr(&ctx, command).await,
        Command::Issue { command } => author::issue(&ctx, command).await,
        Command::Milestone { command } => milestone::run(&ctx, command).await,
        Command::Label { command } => label::run(&ctx, command).await,
        Command::Cost(args) => cost::run(&ctx, args).await,
        Command::Gh { command } => gh::run(&ctx, command).await,
        Command::Notify { command } => notify::run(&ctx, command).await,
        Command::Device { command } => device::run(&ctx, command).await,
        Command::Update(args) => update::run(&ctx, args).await,
        Command::Run(args) => run::run(&ctx, args).await,
        Command::Journal(args) => journal::run(&ctx, args).await,
        Command::Tui => tui::run(&ctx).await,
        Command::Gui(args) => gui::run(&ctx, args).await,
        Command::Completions { .. } | Command::WorkflowStep { .. } => {
            unreachable!("main does these before dispatch")
        }
    };
    if check_version {
        crate::version::check(&ctx).await;
    }
    result
}

/// A review guide's size for people.
pub fn guide_size(bytes: u64) -> String {
    review_guide::size(bytes)
}

/// The registered projects `selectors` name, each once and in the order named: by name, id,
/// root path (a relative one like `.` too) or `owner/name` (any case). One unknown selector is
/// an error (exit 3).
pub async fn find_projects(ctx: &Ctx, selectors: &[String]) -> Result<Vec<ProjectDto>, ErrorBody> {
    if selectors.is_empty() {
        return Ok(Vec::new());
    }
    let registered: Vec<ProjectDto> = ctx.client.get(routes::PROJECTS).await?;
    let mut found: Vec<ProjectDto> = Vec::with_capacity(selectors.len());
    for selector in selectors {
        let path = std::fs::canonicalize(selector)
            .ok()
            .map(|p| p.display().to_string());
        let project = registered
            .iter()
            .find(|p| {
                [&p.name, &p.id, &p.root].contains(&selector)
                    || (!p.repo.is_empty() && p.repo.eq_ignore_ascii_case(selector))
                    || path.as_ref() == Some(&p.root)
            })
            .ok_or_else(|| {
                ErrorBody::new(ErrorCode::NotFound, format!("no project `{selector}`"))
                    .with_hint("see the registered projects with `vett project list`")
            })?;
        if !found.iter().any(|p| p.id == project.id) {
            found.push(project.clone());
        }
    }
    Ok(found)
}

/// The ids of `projects`, comma-separated as the daemon's `projects` filters take them; `None`
/// for none (no filter).
pub fn project_ids(projects: &[ProjectDto]) -> Option<String> {
    (!projects.is_empty()).then(|| {
        projects
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>()
            .join(",")
    })
}

pub fn cwd() -> Result<std::path::PathBuf, ErrorBody> {
    std::env::current_dir()
        .map_err(|e| ErrorBody::internal(format!("cannot read the current directory: {e}")))
}
