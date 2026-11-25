use futures::StreamExt;

use super::CmdResult;
use crate::ctx::Ctx;

/// Always JSON lines, one event per line, until the daemon closes the stream.
pub async fn run(ctx: &Ctx, after: Option<u64>) -> CmdResult {
    let mut events = ctx.client.events(after).await?;
    while let Some(event) = events.next().await {
        println!(
            "{}",
            serde_json::to_string(&event?).expect("event serializes")
        );
    }
    Ok(())
}
