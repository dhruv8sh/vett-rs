use vett_api::{StatusDto, routes};

use super::CmdResult;
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx) -> CmdResult {
    let status: StatusDto = ctx.client.get(routes::STATUS).await?;
    if ctx.json {
        output::print_json(&status);
    } else {
        out!(
            "daemon    running (pid {}, up {})",
            status.pid,
            output::fmt_uptime(status.uptime_secs)
        );
        out!("version   {}", status.version);
        out!("projects  {}", status.projects);
        out!("socket    {}", status.socket);
        out!("awake     {}", output::keep_awake(&status.keep_awake));
    }
    Ok(())
}
