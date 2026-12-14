use vett_api::{QueuedReviewDto, RecoveredDto, StatusDto, routes};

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
        if let Some(line) = update_line(&status) {
            out!("update    {line}");
        }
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
        for line in queue_lines(&status.review_queue) {
            out!("  {line}");
        }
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
        for line in rerun_hints(&status.recovered) {
            out!("          {line}");
        }
    }
    Ok(())
}

/// The update hint: a newer release, or a restart waiting on the updated binary.
fn update_line(status: &StatusDto) -> Option<String> {
    if status.restart_pending {
        return Some(
            "vett was updated; the daemon restarts on it once no work is running".to_string(),
        );
    }
    status.update.as_ref().map(|u| {
        format!(
            "vett {} is available — `vett update` ({})",
            u.latest, u.notes_url
        )
    })
}

/// Most queued reviews `vett status` lists one by one.
const QUEUE_SHOWN: usize = 10;

/// One line per queued review (the first [`QUEUE_SHOWN`]): what it is and what holds it.
fn queue_lines(queue: &[QueuedReviewDto]) -> Vec<String> {
    let mut lines: Vec<String> = queue
        .iter()
        .take(QUEUE_SHOWN)
        .map(|q| {
            let why = q.held_by.as_deref().unwrap_or("next in line");
            format!("{}#{} ({})  waits: {why}", q.repo, q.number, q.priority)
        })
        .collect();
    if queue.len() > QUEUE_SHOWN {
        lines.push(format!("… and {} more", queue.len() - QUEUE_SHOWN));
    }
    lines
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
    if r.builds_stopped > 0 {
        parts.push(format!(
            "{} stopped",
            count(r.builds_stopped, "leftover build", "leftover builds")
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

/// How to run again each build cancelled because the daemon restarted: builds are not
/// idempotent, so they are not rerun on their own.
fn rerun_hints(r: &RecoveredDto) -> Vec<String> {
    r.builds_cancelled_ids
        .iter()
        .map(|id| format!("run build {id} again with `vett build rerun {id}`"))
        .collect()
}

#[cfg(test)]
mod tests {
    use vett_api::{RecoveredDto, StatusDto};

    use super::{recovered_line, rerun_hints, update_line};

    fn status() -> StatusDto {
        serde_json::from_value(serde_json::json!({
            "version": "0.4.0", "pid": 1, "started_at": "", "uptime_secs": 0,
            "projects": 0, "socket": ""
        }))
        .unwrap()
    }

    #[test]
    fn status_hints_a_new_release_then_a_pending_restart() {
        let mut s = status();
        assert_eq!(update_line(&s), None);
        s.update = Some(Box::new(vett_api::UpdateDto {
            current: "0.4.0".into(),
            latest: "0.4.1".into(),
            tag: "v0.4.1".into(),
            notes_url: "https://github.com/dhruv8sh/vett-rs/releases/tag/v0.4.1".into(),
        }));
        assert_eq!(
            update_line(&s).unwrap(),
            "vett 0.4.1 is available — `vett update` (https://github.com/dhruv8sh/vett-rs/releases/tag/v0.4.1)"
        );
        s.restart_pending = true;
        assert!(update_line(&s).unwrap().contains("restarts on it once"));
    }

    #[test]
    fn cancelled_builds_are_offered_a_rerun() {
        let r = RecoveredDto {
            builds_cancelled: 1,
            builds_cancelled_ids: vec!["b-1".into()],
            ..RecoveredDto::default()
        };
        assert_eq!(
            rerun_hints(&r),
            vec!["run build b-1 again with `vett build rerun b-1`".to_string()]
        );
        assert_eq!(rerun_hints(&RecoveredDto::default()), Vec::<String>::new());
    }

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
            builds_stopped: 1,
            agents_stopped: 2,
            ..RecoveredDto::default()
        };
        assert_eq!(
            recovered_line(&r).as_deref(),
            Some(
                "after a crash: 2 reviews requeued, 1 review failed (interrupted too often), \
                 3 builds cancelled, 1 leftover build stopped, 2 leftover agents stopped"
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
