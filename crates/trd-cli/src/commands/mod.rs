mod build;
mod daemon;
mod events;
mod list;
mod project;
pub mod setup;
mod status;
mod task;

use trd_api::ErrorBody;

use crate::cli::{Cli, Command};
use crate::ctx::Ctx;

pub type CmdResult = Result<(), ErrorBody>;

pub async fn dispatch(cli: Cli) -> CmdResult {
    let ctx = Ctx::new(cli.json)?;
    match cli.command {
        Command::Daemon(args) => daemon::run(&ctx, args).await,
        Command::Status => status::run(&ctx).await,
        Command::Project { command } => project::run(&ctx, command).await,
        Command::List(args) => list::run(&ctx, args).await,
        Command::Setup(args) => setup::run(&ctx, args).await,
        Command::Task { command } => task::run(&ctx, command).await,
        Command::Build { command } => build::run(&ctx, command).await,
        Command::Events { after } => events::run(&ctx, after).await,
    }
}

pub fn cwd() -> Result<std::path::PathBuf, ErrorBody> {
    std::env::current_dir()
        .map_err(|e| ErrorBody::internal(format!("cannot read the current directory: {e}")))
}
