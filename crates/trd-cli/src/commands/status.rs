use trd_api::{StatusDto, routes};

use super::CmdResult;
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx) -> CmdResult {
    let status: StatusDto = ctx.client.get(routes::STATUS).await?;
    if ctx.json {
        output::print_json(&status);
    } else {
        println!(
            "daemon    running (pid {}, up {})",
            status.pid,
            output::fmt_uptime(status.uptime_secs)
        );
        println!("version   {}", status.version);
        println!("projects  {}", status.projects);
        println!("socket    {}", status.socket);
    }
    Ok(())
}
