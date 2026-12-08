use vett_api::{CostParams, CostReportDto};

use super::CmdResult;
use crate::cli::CostArgs;
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, args: CostArgs) -> CmdResult {
    let projects = super::find_projects(ctx, &args.project).await?;
    let report = ctx
        .client
        .costs(&CostParams {
            since: Some(args.since),
            project: None,
            projects: super::project_ids(&projects),
            by: Some(args.by.as_str().to_string()),
        })
        .await?;
    if ctx.json {
        output::print_json(&report);
    } else {
        print(&report);
    }
    Ok(())
}

fn print(r: &CostReportDto) {
    out!("{}", output::cost_table(r));
    let cap = match r.cap.cap_usd {
        Some(cap) => format!(
            "today ${:.2} of the ${cap:.2} daily cap ({}, {})",
            r.cap.spent_usd, r.cap.scope, r.cap.level
        ),
        None => format!(
            "today ${:.2}; no daily cap (cost.daily_cap_usd)",
            r.cap.spent_usd
        ),
    };
    out!("since {} · {cap}", r.since);
    out!("note: {}", r.note);
}
