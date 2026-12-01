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
        out!(
            "builds    {} running, {} queued",
            status.builds_running,
            status.builds_queued
        );
        for r in &status.remotes {
            out!(
                "  {:<8}{}/{} running, {} queued",
                r.name,
                r.running,
                r.max_concurrent,
                r.queued
            );
        }
        out!(
            "reviews   {} running, {} queued, {} drafted",
            status.reviews_running,
            status.reviews_queued,
            status.reviews_drafted
        );
        if status.reviews_drafted > 0 {
            out!("          post them with `vett review post --all` (asks first)");
        }
        out!("awake     {}", output::keep_awake(&status.keep_awake));
    }
    Ok(())
}
