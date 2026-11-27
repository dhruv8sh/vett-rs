use futures::StreamExt;
use vett_client::Since;

use super::CmdResult;
use crate::ctx::Ctx;

/// Always JSON lines, one event per line, until the daemon shuts down. Without `after`, only
/// events from now on; with it, the log is replayed from there first.
pub async fn run(ctx: &Ctx, after: Option<u64>) -> CmdResult {
    let mut events = ctx
        .client
        .events(after.map_or(Since::Now, Since::After))
        .await?;
    while let Some(event) = events.next().await {
        out!(
            "{}",
            serde_json::to_string(&event?).expect("event serializes")
        );
    }
    Ok(())
}
