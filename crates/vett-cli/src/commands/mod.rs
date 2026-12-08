mod apps;
mod author;
mod build;
mod config;
mod cost;
pub mod daemon;
mod events;
mod item;
mod launch;
mod list;
pub mod milestone;
mod notify;
mod profile;
mod project;
mod review;
mod review_guide;
mod selection_args;
pub mod setup;
mod status;
mod task;
mod tui;
mod worktree;

pub use selection_args::SelectionArgs;
use vett_api::ErrorBody;

use crate::cli::Command;
use crate::ctx::Ctx;

pub type CmdResult = Result<(), ErrorBody>;

/// Runs `command` (`main` turns a bare `vett` into `Tui` or a usage error first).
pub async fn dispatch(json: bool, command: Command) -> CmdResult {
    let ctx = Ctx::new(json)?;
    // The TUI checks the daemon version itself, before it opens.
    let check_version = !matches!(command, Command::Daemon(_) | Command::Stop | Command::Tui);
    let result = match command {
        Command::Daemon(args) => daemon::run(&ctx, args).await,
        Command::Stop => {
            daemon::run(
                &ctx,
                crate::cli::DaemonArgs {
                    command: Some(crate::cli::DaemonCommand::Stop),
                    detach: false,
                },
            )
            .await
        }
        Command::Status => status::run(&ctx).await,
        Command::Profile { command } => profile::run(&ctx, command).await,
        Command::Project { command } => project::run(&ctx, command).await,
        Command::List(args) => list::run(&ctx, args).await,
        Command::Setup(args) => setup::run(&ctx, args).await,
        Command::Task { command } => task::run(&ctx, command).await,
        Command::Worktree { command } => worktree::run(&ctx, command).await,
        Command::Build { command } => build::run(&ctx, command).await,
        Command::Config { command } => config::run(&ctx, command).await,
        Command::Review { command } => review::run(&ctx, command).await,
        Command::Events { after, kinds } => events::run(&ctx, after, &kinds).await,
        Command::Pr { command } => author::pr(&ctx, command).await,
        Command::Issue { command } => author::issue(&ctx, command).await,
        Command::Milestone { command } => milestone::run(&ctx, command).await,
        Command::Cost(args) => cost::run(&ctx, args).await,
        Command::Notify { command } => notify::run(&ctx, command).await,
        Command::Tui => tui::run(&ctx).await,
        Command::Completions { .. } => unreachable!("main prints completions before dispatch"),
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

pub fn cwd() -> Result<std::path::PathBuf, ErrorBody> {
    std::env::current_dir()
        .map_err(|e| ErrorBody::internal(format!("cannot read the current directory: {e}")))
}
