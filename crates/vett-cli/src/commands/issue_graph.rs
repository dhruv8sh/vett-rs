//! `vett issue graph`, `vett issue ready` and `vett issue plan`: the dependency graph across
//! issues, what can start now, and the open work split among developers.

use std::path::Path;

use vett_api::{
    ErrorBody, ErrorCode, GraphStateParam, IssueGraphDto, IssueGraphParams, IssuePlanDto,
    ScopeParam,
};

use super::{CmdResult, cwd};
use crate::cli::{
    GraphFormat, GraphStateArg, IssueGraphArgs, IssueGraphFilterArgs, IssuePlanArgs, IssueReadyArgs,
};
use crate::ctx::Ctx;
use crate::output;

async fn params(ctx: &Ctx, f: &IssueGraphFilterArgs) -> Result<IssueGraphParams, ErrorBody> {
    let projects = super::find_projects(ctx, &f.project).await?;
    Ok(IssueGraphParams {
        scope: if f.current {
            ScopeParam::Current
        } else {
            ScopeParam::All
        },
        cwd: Some(cwd()?.display().to_string()),
        projects: super::project_ids(&projects),
        state: f.state.map(|s| match s {
            GraphStateArg::Open => GraphStateParam::Open,
            GraphStateArg::Closed => GraphStateParam::Closed,
            GraphStateArg::All => GraphStateParam::All,
        }),
        milestone: f.milestone.clone(),
        labels: (!f.labels.is_empty()).then(|| f.labels.join(",")),
        assignee: f.assignee.clone(),
        author: f.author.clone(),
        status: f.status.clone(),
        root: f.root.clone(),
        query: f.query.clone(),
        refresh: f.refresh,
        devs: None,
    })
}

fn warnings(warnings: &[vett_api::WarningDto]) {
    for w in warnings {
        eprintln!("warning: {}: {}", w.repo, w.message);
        if let Some(hint) = &w.hint {
            eprintln!("  hint: {hint}");
        }
    }
}

/// `#N` when every key is in one repository, else the key.
fn shortener<'a>(keys: impl IntoIterator<Item = &'a str>) -> impl Fn(&str) -> String {
    let repos: std::collections::BTreeSet<&str> = keys
        .into_iter()
        .map(|k| k.rsplit_once('#').map_or(k, |(r, _)| r))
        .collect();
    let single = repos.len() <= 1;
    move |key: &str| match key.rfind('#') {
        Some(i) if single => key[i..].to_string(),
        _ => key.to_string(),
    }
}

fn cycles_report(cycles: &[Vec<String>], short: &dyn Fn(&str) -> String) {
    for c in cycles {
        let names: Vec<String> = c.iter().map(|k| short(k)).collect();
        eprintln!(
            "error: blocker cycle: {} block each other",
            names.join(", ")
        );
        eprintln!("  hint: remove one link with `vett issue block <N> --by <M> --unblock`");
    }
}

pub async fn graph(ctx: &Ctx, args: IssueGraphArgs) -> CmdResult {
    let p = params(ctx, &args.filter).await?;
    let graph = ctx.client.issue_graph(&p).await?;
    if let Some(path) = &args.diagram {
        write_diagram(
            path,
            &vett_api::graph_dot(&graph),
            &vett_api::graph_mermaid(&graph),
        )
        .await?;
        if !ctx.json {
            warnings(&graph.warnings);
            out!("Wrote {} issues to {}", graph.nodes.len(), path.display());
            return Ok(());
        }
    }
    if ctx.json || args.format == GraphFormat::Json {
        output::print_json(&graph);
        return Ok(());
    }
    warnings(&graph.warnings);
    match args.format {
        GraphFormat::Dot => out!("{}", vett_api::graph_dot(&graph).trim_end()),
        GraphFormat::Mermaid => out!("{}", vett_api::graph_mermaid(&graph).trim_end()),
        GraphFormat::Tree | GraphFormat::Json => print_tree(&graph),
    }
    Ok(())
}

fn print_tree(graph: &IssueGraphDto) {
    if graph.nodes.is_empty() {
        out!("No issues match.");
        return;
    }
    out!("{}", vett_api::graph_tree(graph).trim_end());
    let short = shortener(graph.nodes.iter().map(|n| n.key.as_str()));
    let list = |keys: &[String]| keys.iter().map(|k| short(k)).collect::<Vec<_>>().join(", ");
    out!("");
    out!(
        "{} issues: {} ready, {} blocked",
        graph.nodes.iter().filter(|n| !n.context).count(),
        graph.ready.len(),
        graph.blocked.len()
    );
    if !graph.ready.is_empty() {
        out!("Ready: {}", list(&graph.ready));
    }
    for c in &graph.critical_paths {
        let path: Vec<String> = c.path.iter().map(|k| short(k)).collect();
        out!(
            "Critical path ({}, {} issues): {}",
            c.milestone.as_deref().unwrap_or("no milestone"),
            c.path.len(),
            path.join(" → ")
        );
    }
    cycles_report(&graph.cycles, &short);
}

pub async fn ready(ctx: &Ctx, args: IssueReadyArgs) -> CmdResult {
    let p = params(ctx, &args.filter).await?;
    let graph = ctx.client.issue_graph(&p).await?;
    let ready: Vec<&vett_api::GraphNodeDto> = graph
        .nodes
        .iter()
        .filter(|n| graph.ready.contains(&n.key))
        .collect();
    if ctx.json {
        output::print_json(&ready);
        return Ok(());
    }
    warnings(&graph.warnings);
    if ready.is_empty() {
        out!("Nothing is ready: every open issue is blocked or has open sub-issues.");
        return Ok(());
    }
    let short = shortener(graph.nodes.iter().map(|n| n.key.as_str()));
    let mut t = output::table(&["ISSUE", "TITLE", "STATUS", "MILESTONE", "ASSIGNEES"]);
    for n in ready {
        t.add_row(vec![
            short(&n.key),
            output::truncate(&n.title, 60),
            n.board_status
                .as_ref()
                .map_or_else(|| n.status.as_str().to_string(), |b| b.name.clone()),
            n.milestone.clone().unwrap_or_else(|| "-".into()),
            if n.assignees.is_empty() {
                "-".into()
            } else {
                n.assignees.join(", ")
            },
        ]);
    }
    out!("{t}");
    cycles_report(&graph.cycles, &short);
    Ok(())
}

pub async fn plan(ctx: &Ctx, args: IssuePlanArgs) -> CmdResult {
    let mut p = params(ctx, &args.filter).await?;
    p.devs = Some(args.devs.clone());
    let plan = ctx.client.issue_plan(&p).await?;
    if let Some(path) = &args.diagram {
        write_diagram(
            path,
            &vett_api::plan_dot(&plan),
            &vett_api::plan_mermaid(&plan),
        )
        .await?;
        if !ctx.json {
            warnings(&plan.warnings);
            out!(
                "Wrote {} issues in {} lanes to {}",
                plan.items.len(),
                plan.lanes.len(),
                path.display()
            );
            return Ok(());
        }
    }
    if ctx.json || args.format == GraphFormat::Json {
        output::print_json(&plan);
        return Ok(());
    }
    warnings(&plan.warnings);
    match args.format {
        GraphFormat::Dot => out!("{}", vett_api::plan_dot(&plan).trim_end()),
        GraphFormat::Mermaid => out!("{}", vett_api::plan_mermaid(&plan).trim_end()),
        GraphFormat::Tree | GraphFormat::Json => print_plan(&plan),
    }
    Ok(())
}

fn print_plan(plan: &IssuePlanDto) {
    if plan.items.is_empty() {
        out!("No open issues to plan.");
    } else {
        out!(
            "{} issues in {} waves across {} lanes\n",
            plan.items.len(),
            plan.waves,
            plan.lanes.len()
        );
        out!("{}", vett_api::plan_tree(plan).trim_end());
    }
    let short = shortener(plan.items.iter().map(|i| i.key.as_str()));
    cycles_report(&plan.cycles, &short);
}

/// What `--diagram FILE` writes, by FILE's extension.
#[derive(Debug, PartialEq, Eq)]
enum Diagram {
    /// Rendered by Graphviz `dot -T<format>`.
    Graphviz(&'static str),
    Dot,
    Mermaid,
    Markdown,
}

fn diagram_kind(path: &Path) -> Result<Diagram, ErrorBody> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    Ok(match ext.as_str() {
        "svg" => Diagram::Graphviz("svg"),
        "png" => Diagram::Graphviz("png"),
        "pdf" => Diagram::Graphviz("pdf"),
        "dot" | "gv" => Diagram::Dot,
        "mmd" | "mermaid" => Diagram::Mermaid,
        "md" | "markdown" => Diagram::Markdown,
        _ => {
            return Err(ErrorBody::new(
                ErrorCode::Usage,
                format!(
                    "cannot tell the diagram format of {}: use .svg, .png, .pdf, .dot, .mmd or .md",
                    path.display()
                ),
            ));
        }
    })
}

async fn write_diagram(path: &Path, dot: &str, mermaid: &str) -> Result<(), ErrorBody> {
    let write = |text: String| {
        std::fs::write(path, text)
            .map_err(|e| ErrorBody::internal(format!("cannot write {}: {e}", path.display())))
    };
    match diagram_kind(path)? {
        Diagram::Dot => write(dot.to_string()),
        Diagram::Mermaid => write(mermaid.to_string()),
        Diagram::Markdown => write(format!("```mermaid\n{mermaid}```\n")),
        Diagram::Graphviz(format) => render_graphviz(path, format, dot).await,
    }
}

/// Runs Graphviz `dot -T<format> -o <path>` on `dot`.
async fn render_graphviz(path: &Path, format: &str, dot: &str) -> Result<(), ErrorBody> {
    use tokio::io::AsyncWriteExt;
    let bin = which::which("dot").map_err(|_| {
        ErrorBody::new(
            ErrorCode::Usage,
            format!("drawing .{format} needs Graphviz, and `dot` is not on PATH"),
        )
        .with_hint("install Graphviz, or write Mermaid instead: `--diagram graph.md`")
    })?;
    let mut child = tokio::process::Command::new(bin)
        .arg(format!("-T{format}"))
        .arg("-o")
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| ErrorBody::internal(format!("cannot run Graphviz `dot`: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(dot.as_bytes())
            .await
            .map_err(|e| ErrorBody::internal(format!("cannot feed Graphviz `dot`: {e}")))?;
    }
    let out = child
        .wait_with_output()
        .await
        .map_err(|e| ErrorBody::internal(format!("Graphviz `dot` failed: {e}")))?;
    if !out.status.success() {
        return Err(ErrorBody::internal(format!(
            "Graphviz `dot` failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagram_kinds_follow_the_extension() {
        assert_eq!(
            diagram_kind(Path::new("a.SVG")).unwrap(),
            Diagram::Graphviz("svg")
        );
        assert_eq!(
            diagram_kind(Path::new("a.png")).unwrap(),
            Diagram::Graphviz("png")
        );
        assert_eq!(diagram_kind(Path::new("a.gv")).unwrap(), Diagram::Dot);
        assert_eq!(diagram_kind(Path::new("a.mmd")).unwrap(), Diagram::Mermaid);
        assert_eq!(
            diagram_kind(Path::new("x/a.md")).unwrap(),
            Diagram::Markdown
        );
        assert!(diagram_kind(Path::new("a.txt")).is_err());
        assert!(diagram_kind(Path::new("a")).is_err());
    }

    #[test]
    fn keys_shorten_only_within_one_repository() {
        let one = shortener(["o/r#1", "o/r#2"]);
        assert_eq!(one("o/r#2"), "#2");
        let two = shortener(["o/r#1", "o/s#2"]);
        assert_eq!(two("o/s#2"), "o/s#2");
    }
}
