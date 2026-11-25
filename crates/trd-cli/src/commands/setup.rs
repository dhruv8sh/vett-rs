use trd_api::{ErrorBody, ErrorCode};

use super::CmdResult;
use crate::cli::SetupArgs;
use crate::ctx::Ctx;

#[allow(clippy::unused_async)] // placeholder; Task 13 replaces it
pub async fn run(_ctx: &Ctx, _args: SetupArgs) -> CmdResult {
    Err(ErrorBody::new(
        ErrorCode::Internal,
        "setup is implemented in the next task",
    ))
}
