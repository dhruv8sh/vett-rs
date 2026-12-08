use vett_api::{RecoveredDto, StatusDto, routes};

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
        match &status.github {
            Some(limits) => {
                for line in super::gh::summary(limits) {
                    out!("github    {line}");
                }
            }
            None => out!("github    budget unknown (`vett gh limits --fresh`)"),
        }
        if let Some(line) = recovered_line(&status.recovered) {
            out!("recovered {line}");
        }
    }
    Ok(())
}

/// What the daemon recovered at startup from a previous one that died, for people;
/// `None` when nothing.
fn recovered_line(r: &RecoveredDto) -> Option<String> {
    let count =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut parts = Vec::new();
    if r.reviews_requeued > 0 {
        parts.push(format!(
            "{} requeued",
            count(r.reviews_requeued, "review", "reviews")
        ));
    }
    if r.reviews_failed > 0 {
        parts.push(format!(
            "{} failed (interrupted too often)",
            count(r.reviews_failed, "review", "reviews")
        ));
    }
    if r.builds_cancelled > 0 {
        parts.push(format!(
            "{} cancelled",
            count(r.builds_cancelled, "build", "builds")
        ));
    }
    if r.agents_stopped > 0 {
        parts.push(format!(
            "{} stopped",
            count(r.agents_stopped, "leftover agent", "leftover agents")
        ));
    }
    (!parts.is_empty()).then(|| format!("after a crash: {}", parts.join(", ")))
}

#[cfg(test)]
mod tests {
    use vett_api::RecoveredDto;

    use super::recovered_line;

    #[test]
    fn nothing_recovered_says_nothing() {
        assert_eq!(recovered_line(&RecoveredDto::default()), None);
    }

    #[test]
    fn recovered_work_is_listed() {
        let r = RecoveredDto {
            reviews_requeued: 2,
            reviews_failed: 1,
            builds_cancelled: 3,
            agents_stopped: 2,
        };
        assert_eq!(
            recovered_line(&r).as_deref(),
            Some(
                "after a crash: 2 reviews requeued, 1 review failed (interrupted too often), \
                 3 builds cancelled, 2 leftover agents stopped"
            )
        );
        let only = RecoveredDto {
            reviews_requeued: 1,
            ..RecoveredDto::default()
        };
        assert_eq!(
            recovered_line(&only).as_deref(),
            Some("after a crash: 1 review requeued")
        );
    }
}
