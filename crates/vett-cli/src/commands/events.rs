use futures::StreamExt;
use vett_client::Since;

use super::CmdResult;
use crate::ctx::Ctx;

/// Always JSON lines, one event per line, until the daemon shuts down. Without `after`, only
/// events from now on; with it, the log is replayed from there first. With `kinds`, only
/// events of those kinds (see [`wanted`]).
pub async fn run(ctx: &Ctx, after: Option<u64>, kinds: &[String]) -> CmdResult {
    let mut events = ctx
        .client
        .events(after.map_or(Since::Now, Since::After))
        .await?;
    while let Some(event) = events.next().await {
        let event = event?;
        if !wanted(kinds, &event.kind) {
            continue;
        }
        out!(
            "{}",
            serde_json::to_string(&event).expect("event serializes")
        );
    }
    Ok(())
}

/// Whether `kind` matches a filter: no filters match all; `a.b` matches itself, `a` matches
/// `a` and every `a.*`.
fn wanted(filters: &[String], kind: &str) -> bool {
    filters.is_empty()
        || filters.iter().any(|f| {
            kind == f
                || kind
                    .strip_prefix(f.as_str())
                    .is_some_and(|rest| rest.starts_with('.'))
        })
}

#[cfg(test)]
mod tests {
    use super::wanted;

    #[test]
    fn kinds_match_exactly_or_by_dotted_prefix() {
        let f = |v: &[&str]| v.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert!(wanted(&[], "build.finished"));
        assert!(wanted(&f(&["build"]), "build.finished"));
        assert!(wanted(&f(&["build.finished"]), "build.finished"));
        assert!(!wanted(&f(&["build.finished"]), "build.started"));
        assert!(!wanted(&f(&["build"]), "builds.x"));
        assert!(wanted(&f(&["task", "review"]), "review.drafted"));
    }
}
