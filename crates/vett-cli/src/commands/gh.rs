//! `vett gh`: GitHub API usage.

use vett_api::{GhBudgetDto, GhLimitsDto, routes};

use super::CmdResult;
use crate::cli::GhCommand;
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, command: GhCommand) -> CmdResult {
    match command {
        GhCommand::Limits { fresh } => {
            let path = if fresh {
                format!("{}?fresh=true", routes::GITHUB_LIMITS)
            } else {
                routes::GITHUB_LIMITS.to_string()
            };
            let limits: GhLimitsDto = ctx.client.get(&path).await?;
            if ctx.json {
                output::print_json(&limits);
            } else {
                for line in summary(&limits) {
                    out!("{line}");
                }
            }
            Ok(())
        }
    }
}

fn budget_line(name: &str, b: &GhBudgetDto) -> String {
    let low = if b.low { "  LOW" } else { "" };
    format!(
        "{name:<8}{}/{} left, resets {}{low}",
        b.remaining, b.limit, b.reset
    )
}

/// One line per budget, then a note when reads are routed over REST.
pub fn summary(limits: &GhLimitsDto) -> Vec<String> {
    let mut lines = vec![
        budget_line("rest", &limits.rest),
        budget_line("graphql", &limits.graphql),
    ];
    if limits.reads_via == "rest" {
        lines.push(
            "GraphQL budget low: pull request and issue lists go over REST until it resets; \
             board updates wait"
                .to_string(),
        );
    } else if limits.rest.low || limits.graphql.low {
        lines.push("background polling paused until the low budget resets".to_string());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budget(remaining: u64, low: bool) -> GhBudgetDto {
        GhBudgetDto {
            limit: 5000,
            remaining,
            used: 5000 - remaining,
            reset: "2026-12-09T03:00:00Z".into(),
            low,
        }
    }

    #[test]
    fn says_when_reads_go_over_rest() {
        let limits = GhLimitsDto {
            rest: budget(4200, false),
            graphql: budget(0, true),
            reads_via: "rest".into(),
            fetched_at: "2026-12-09T02:00:00Z".into(),
        };
        assert_eq!(
            summary(&limits),
            [
                "rest    4200/5000 left, resets 2026-12-09T03:00:00Z",
                "graphql 0/5000 left, resets 2026-12-09T03:00:00Z  LOW",
                "GraphQL budget low: pull request and issue lists go over REST until it \
                 resets; board updates wait",
            ]
        );
    }

    #[test]
    fn healthy_budgets_are_two_lines() {
        let limits = GhLimitsDto {
            rest: budget(4200, false),
            graphql: budget(3000, false),
            reads_via: "graphql".into(),
            fetched_at: "2026-12-09T02:00:00Z".into(),
        };
        assert_eq!(summary(&limits).len(), 2);
    }
}
