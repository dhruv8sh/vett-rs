mod build;
pub mod daemon;
mod events;
mod list;
mod project;
mod review;
pub mod setup;
mod status;
mod task;

use trd_api::ErrorBody;

use crate::cli::{Cli, Command};
use crate::ctx::Ctx;

pub type CmdResult = Result<(), ErrorBody>;

pub async fn dispatch(cli: Cli) -> CmdResult {
    let ctx = Ctx::new(cli.json)?;
    let check_version = !matches!(cli.command, Command::Daemon(_));
    let result = match cli.command {
        Command::Daemon(args) => daemon::run(&ctx, args).await,
        Command::Status => status::run(&ctx).await,
        Command::Project { command } => project::run(&ctx, command).await,
        Command::List(args) => list::run(&ctx, args).await,
        Command::Setup(args) => setup::run(&ctx, args).await,
        Command::Task { command } => task::run(&ctx, command).await,
        Command::Build { command } => build::run(&ctx, command).await,
        Command::Review { command } => review::run(&ctx, command).await,
        Command::Events { after } => events::run(&ctx, after).await,
    };
    if check_version {
        crate::version::check(&ctx).await;
    }
    result
}

pub fn cwd() -> Result<std::path::PathBuf, ErrorBody> {
    std::env::current_dir()
        .map_err(|e| ErrorBody::internal(format!("cannot read the current directory: {e}")))
}
