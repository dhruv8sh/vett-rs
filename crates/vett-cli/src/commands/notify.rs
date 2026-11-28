use super::CmdResult;
use crate::cli::NotifyCommand;
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, command: NotifyCommand) -> CmdResult {
    match command {
        NotifyCommand::Test => {
            let sent = ctx.client.notify_test().await?;
            if ctx.json {
                output::print_json(&sent);
            } else {
                out!("sent a test notification");
                if !sent.enabled {
                    out!(
                        "note: notifications.enabled is off, so events do not notify \
                         (`vett config set notifications.enabled true`)"
                    );
                }
            }
            Ok(())
        }
    }
}
