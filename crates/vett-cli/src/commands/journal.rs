//! `vett journal`: the daemon's record of mutating calls and previews.

use std::time::Duration;

use vett_api::{JournalEntryDto, JournalParams};

use super::CmdResult;
use crate::cli::JournalArgs;
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, args: JournalArgs) -> CmdResult {
    let mut params = JournalParams {
        after: args.after,
        limit: args.limit,
    };
    let first = ctx.client.journal(&params).await?;
    if !args.follow {
        if ctx.json {
            output::print_json(&first);
        } else if first.is_empty() {
            out!("No journal entries.");
        } else {
            out!("{}", table(&first));
        }
        return Ok(());
    }
    // Following: JSON lines, or table rows as they come.
    let mut batch = first;
    let mut header = true;
    loop {
        if let Some(last) = batch.last() {
            params.after = last.seq;
        }
        if ctx.json {
            for e in &batch {
                out!("{}", serde_json::to_string(e).expect("entry serializes"));
            }
        } else if !batch.is_empty() {
            let t = table(&batch).to_string();
            let mut lines = t.lines();
            if !header {
                lines.next();
            }
            for l in lines {
                out!("{l}");
            }
            header = false;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        params.limit = None;
        batch = ctx.client.journal(&params).await?;
    }
}

pub fn table(entries: &[JournalEntryDto]) -> comfy_table::Table {
    let mut t = output::table(&[
        "SEQ",
        "AT",
        "PACKAGE",
        "PRIMITIVE",
        "EFFECT",
        "MODE",
        "INITIATOR",
        "ERROR",
    ]);
    for e in entries {
        t.add_row(vec![
            e.seq.to_string(),
            if e.at.is_empty() {
                "-".to_owned()
            } else {
                e.at.clone()
            },
            e.package.clone(),
            e.primitive.clone(),
            e.effect.clone(),
            e.mode.clone(),
            e.initiator.clone(),
            e.error.clone().unwrap_or_else(|| "-".to_owned()),
        ]);
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_has_one_row_per_entry_and_dashes_for_no_error() {
        let e = |seq, error: Option<&str>| JournalEntryDto {
            seq,
            at: "2026-01-01T00:00:00Z".into(),
            trace: 1,
            primitive: "fs.write".into(),
            package: "notes".into(),
            effect: "write".into(),
            mode: "dry_run".into(),
            initiator: "person".into(),
            preview: serde_json::Value::Null,
            error: error.map(Into::into),
        };
        let text = table(&[e(1, None), e(2, Some("denied"))]).to_string();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert!(lines[0].contains("SEQ") && lines[0].contains("INITIATOR"));
        assert!(lines[1].contains("fs.write") && lines[1].trim_end().ends_with('-'));
        assert!(lines[2].contains("denied"));
    }
}
