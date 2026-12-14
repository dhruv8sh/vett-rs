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
        keep: None,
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
            out!("Wrote {} issues to {}", graph.nodes.len(), path.display());
        }
    }
    if let Some(target) = &args.post {
        let body = graph_comment(&graph, &filters_text(&p));
        post(ctx, &args.filter, target, &body, args.yes).await?;
    }
    if (args.diagram.is_some() || args.post.is_some()) && !ctx.json {
        warnings(&graph.warnings);
        return Ok(());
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
    let previous = args.since.as_deref().map(read_plan).transpose()?;
    p.keep = previous.as_ref().map(keep_param).filter(|k| !k.is_empty());
    let plan = ctx.client.issue_plan(&p).await?;
    if let Some(path) = &args.save {
        let json = serde_json::to_string_pretty(&plan).expect("plan serializes");
        std::fs::write(path, json + "\n")
            .map_err(|e| ErrorBody::internal(format!("cannot write {}: {e}", path.display())))?;
    }
    if let Some(previous) = &previous
        && !ctx.json
    {
        for line in plan_changes(previous, &plan) {
            out!("{line}");
        }
        out!("");
    }
    if let Some(path) = &args.diagram {
        write_diagram(
            path,
            &vett_api::plan_dot(&plan),
            &vett_api::plan_mermaid(&plan),
        )
        .await?;
        if !ctx.json {
            out!(
                "Wrote {} issues in {} lanes to {}",
                plan.items.len(),
                plan.lanes.len(),
                path.display()
            );
        }
    }
    if let Some(target) = &args.post {
        let body = plan_comment(&plan, &filters_text(&p));
        post(ctx, &args.filter, target, &body, args.yes).await?;
    }
    if args.assign {
        if args.devs.trim().parse::<usize>().is_ok() {
            return Err(ErrorBody::new(
                ErrorCode::Usage,
                "--assign needs the developers' logins: --devs alice,bob",
            ));
        }
        assign(ctx, &plan, args.yes).await?;
    }
    if (args.diagram.is_some() || args.post.is_some() || args.assign) && !ctx.json {
        warnings(&plan.warnings);
        return Ok(());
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

/// The filters of `p` as `--flag value` words; empty for none.
fn filters_text(p: &IssueGraphParams) -> String {
    let mut parts = Vec::new();
    let mut add = |flag: &str, v: &Option<String>| {
        if let Some(v) = v.as_deref().filter(|v| !v.is_empty()) {
            parts.push(format!("--{flag} {v}"));
        }
    };
    add("milestone", &p.milestone);
    add("label", &p.labels);
    add("assignee", &p.assignee);
    add("author", &p.author);
    add("status", &p.status);
    add("root", &p.root);
    add("query", &p.query);
    if let Some(state) = p.state {
        let state = match state {
            GraphStateParam::Open => "open",
            GraphStateParam::Closed => "closed",
            GraphStateParam::All => "all",
        };
        parts.push(format!("--state {state}"));
    }
    parts.join(" ")
}

/// Marks vett's diagram comments.
const COMMENT_MARK: &str = "<!-- vett: issue graph -->";

/// The comment `--post` puts on an issue or pull request for the graph.
fn graph_comment(graph: &IssueGraphDto, filters: &str) -> String {
    let short = shortener(graph.nodes.iter().map(|n| n.key.as_str()));
    let mut body = format!(
        "{COMMENT_MARK}\n**Issue graph**{}: {} issues, {} ready, {} blocked\n",
        if filters.is_empty() {
            String::new()
        } else {
            format!(" (`{filters}`)")
        },
        graph.nodes.iter().filter(|n| !n.context).count(),
        graph.ready.len(),
        graph.blocked.len()
    );
    for c in &graph.critical_paths {
        let path: Vec<String> = c.path.iter().map(|k| short(k)).collect();
        let _ = std::fmt::Write::write_fmt(
            &mut body,
            format_args!(
                "\nCritical path ({}): {}",
                c.milestone.as_deref().unwrap_or("no milestone"),
                path.join(" → ")
            ),
        );
    }
    body.push_str("\n\n```mermaid\n");
    body.push_str(&vett_api::graph_mermaid(graph));
    body.push_str("```\n\n<sub>Drawn by `vett issue graph`. Green: ready, red: blocked, yellow: in progress, blue: epic, grey: done.</sub>\n");
    body
}

/// The comment `--post` puts on an issue or pull request for the plan.
fn plan_comment(plan: &IssuePlanDto, filters: &str) -> String {
    format!(
        "{COMMENT_MARK}\n**Work plan**{}: {} issues in {} waves across {} lanes\n\n```mermaid\n{}```\n\n<details><summary>Lanes</summary>\n\n```text\n{}```\n</details>\n\n<sub>Drawn by `vett issue plan`. Thick red arrows are hand-offs between lanes.</sub>\n",
        if filters.is_empty() {
            String::new()
        } else {
            format!(" (`{filters}`)")
        },
        plan.items.len(),
        plan.waves,
        plan.lanes.len(),
        vett_api::plan_mermaid(plan),
        vett_api::plan_tree(plan),
    )
}

/// Comments `body` on `target`, after showing it and asking (unless `yes`).
async fn post(
    ctx: &Ctx,
    filter: &IssueGraphFilterArgs,
    target: &str,
    body: &str,
    yes: bool,
) -> Result<(), ErrorBody> {
    let item = crate::cli::ItemRefArgs {
        item: target.to_string(),
        project: filter.project.first().cloned(),
    };
    let (repo, number) = super::item::resolve(ctx, &item, vett_api::ItemKindDto::Issue).await?;
    if !yes {
        ask(&format!("{body}\nComment this on {repo}#{number}?"))?;
    }
    let posted = ctx.client.comment(&repo, number, body).await?;
    if !ctx.json {
        out!("Posted {}", posted.url);
    }
    Ok(())
}

fn read_plan(path: &Path) -> Result<IssuePlanDto, ErrorBody> {
    let text = std::fs::read_to_string(path).map_err(|e| {
        ErrorBody::new(
            ErrorCode::Usage,
            format!("cannot read {}: {e}", path.display()),
        )
    })?;
    serde_json::from_str(&text).map_err(|e| {
        ErrorBody::new(
            ErrorCode::Usage,
            format!(
                "{} is not a plan (`vett issue plan --format json`): {e}",
                path.display()
            ),
        )
    })
}

/// The `keep` parameter: each issue of `plan` with its lane's name.
fn keep_param(plan: &IssuePlanDto) -> String {
    plan.items
        .iter()
        .filter_map(|i| Some(format!("{}={}", i.key, plan.lanes.get(i.lane)?.name)))
        .collect::<Vec<_>>()
        .join(",")
}

/// What changed from `old` to `new`: issues added, gone (closed or filtered out) and moved
/// between lanes.
fn plan_changes(old: &IssuePlanDto, new: &IssuePlanDto) -> Vec<String> {
    let lane = |p: &IssuePlanDto, k: &str| {
        p.items
            .iter()
            .find(|i| i.key == k)
            .and_then(|i| p.lanes.get(i.lane))
            .map(|l| l.name.clone())
    };
    let short = shortener(old.items.iter().chain(&new.items).map(|i| i.key.as_str()));
    let mut out = Vec::new();
    let added: Vec<String> = new
        .items
        .iter()
        .filter(|i| lane(old, &i.key).is_none())
        .map(|i| {
            format!(
                "{} → {}",
                short(&i.key),
                lane(new, &i.key).unwrap_or_default()
            )
        })
        .collect();
    let gone: Vec<String> = old
        .items
        .iter()
        .filter(|i| lane(new, &i.key).is_none())
        .map(|i| short(&i.key))
        .collect();
    let moved: Vec<String> = new
        .items
        .iter()
        .filter_map(|i| {
            let (was, now) = (lane(old, &i.key)?, lane(new, &i.key)?);
            (was != now).then(|| format!("{} {was} → {now}", short(&i.key)))
        })
        .collect();
    if added.is_empty() && gone.is_empty() && moved.is_empty() {
        out.push("No changes since the previous plan.".to_string());
        return out;
    }
    if !added.is_empty() {
        out.push(format!("New: {}", added.join(", ")));
    }
    if !gone.is_empty() {
        out.push(format!("Done or gone: {}", gone.join(", ")));
    }
    if !moved.is_empty() {
        out.push(format!("Moved: {}", moved.join(", ")));
    }
    out
}

/// Each unassigned planned issue with the login of its lane.
fn assignments(plan: &IssuePlanDto) -> Vec<(String, String)> {
    plan.items
        .iter()
        .filter(|i| !i.pinned)
        .filter_map(|i| {
            let lane = &plan.lanes.get(i.lane)?.name;
            Some((i.key.clone(), lane.clone()))
        })
        .collect()
}

/// `--assign`: sets each unassigned issue's assignee to its lane's developer, after asking.
async fn assign(ctx: &Ctx, plan: &IssuePlanDto, yes: bool) -> Result<(), ErrorBody> {
    let todo = assignments(plan);
    if todo.is_empty() {
        if !ctx.json {
            out!("Every planned issue is already assigned.");
        }
        return Ok(());
    }
    let short = shortener(todo.iter().map(|(k, _)| k.as_str()));
    if !yes {
        let lines: Vec<String> = todo
            .iter()
            .map(|(k, login)| format!("  {} → {login}", short(k)))
            .collect();
        ask(&format!(
            "{}\nAssign these {} issues on GitHub?",
            lines.join("\n"),
            todo.len()
        ))?;
    }
    let mut failed = 0;
    for (key, login) in &todo {
        let Some((repo, number)) = key
            .rsplit_once('#')
            .and_then(|(r, n)| Some((r, n.parse::<u64>().ok()?)))
        else {
            continue;
        };
        match ctx
            .client
            .add_assignees(repo, number, std::slice::from_ref(login))
            .await
        {
            Ok(_) => {
                if !ctx.json {
                    out!("{} → {login}", short(key));
                }
            }
            Err(e) => {
                failed += 1;
                let body = e.body();
                eprintln!("error: cannot assign {key} to {login}: {}", body.message);
            }
        }
    }
    if failed > 0 {
        return Err(ErrorBody::new(
            ErrorCode::Internal,
            format!("{failed} of {} assignments failed", todo.len()),
        ));
    }
    Ok(())
}

/// Shows `question` and asks on a terminal; fails off one.
fn ask(question: &str) -> Result<(), ErrorBody> {
    use std::io::IsTerminal;
    if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "not on a terminal: pass --yes to post or assign without asking",
        ));
    }
    eprintln!("{question}");
    let yes = dialoguer::Confirm::new()
        .with_prompt("Go ahead?")
        .default(false)
        .interact_opt()
        .ok()
        .flatten()
        .unwrap_or(false);
    if yes {
        Ok(())
    } else {
        Err(ErrorBody::new(
            ErrorCode::Usage,
            "cancelled; nothing was changed",
        ))
    }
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
    fn comments_carry_the_filters_and_the_diagram() {
        let p = IssueGraphParams {
            milestone: Some("v1".into()),
            state: Some(GraphStateParam::All),
            ..IssueGraphParams::default()
        };
        assert_eq!(filters_text(&p), "--milestone v1 --state all");
        let graph = IssueGraphDto {
            nodes: Vec::new(),
            ready: Vec::new(),
            blocked: Vec::new(),
            critical_paths: vec![vett_api::CriticalPathDto {
                milestone: Some("v1".into()),
                path: vec!["o/r#1".into(), "o/r#2".into()],
            }],
            cycles: Vec::new(),
            warnings: Vec::new(),
        };
        let body = graph_comment(&graph, &filters_text(&p));
        assert!(body.starts_with(COMMENT_MARK), "{body}");
        assert!(body.contains("(`--milestone v1 --state all`)"), "{body}");
        assert!(body.contains("Critical path (v1): #1 → #2"), "{body}");
        assert!(body.contains("```mermaid\nflowchart LR\n"), "{body}");
    }

    #[test]
    fn only_unassigned_issues_are_assigned_to_their_lane() {
        let item = |n: u64, lane, pinned| vett_api::PlanItemDto {
            key: format!("o/r#{n}"),
            title: String::new(),
            url: String::new(),
            status: vett_api::NodeStatusDto::Ready,
            wave: 0,
            lane,
            size: 1,
            pinned,
            kept: false,
            blocked_by: Vec::new(),
            waiting_on: Vec::new(),
        };
        let lane = |name: &str| vett_api::LaneDto {
            name: name.into(),
            load: 1,
        };
        let plan = IssuePlanDto {
            lanes: vec![lane("alice"), lane("bob")],
            waves: 1,
            items: vec![item(1, 0, false), item(2, 1, true), item(3, 1, false)],
            handoffs: Vec::new(),
            cycles: Vec::new(),
            warnings: Vec::new(),
        };
        assert_eq!(
            assignments(&plan),
            [
                ("o/r#1".to_string(), "alice".to_string()),
                ("o/r#3".to_string(), "bob".to_string())
            ]
        );
        assert!(plan_comment(&plan, "").contains("2 lanes"));
        assert_eq!(keep_param(&plan), "o/r#1=alice,o/r#2=bob,o/r#3=bob");

        let mut next = plan.clone();
        assert_eq!(
            plan_changes(&plan, &next),
            ["No changes since the previous plan."]
        );
        next.items.remove(0);
        next.items[1].lane = 0;
        next.items.push(item(4, 1, false));
        assert_eq!(
            plan_changes(&plan, &next),
            ["New: #4 → bob", "Done or gone: #1", "Moved: #3 bob → alice"]
        );
    }

    #[test]
    fn keys_shorten_only_within_one_repository() {
        let one = shortener(["o/r#1", "o/r#2"]);
        assert_eq!(one("o/r#2"), "#2");
        let two = shortener(["o/r#1", "o/s#2"]);
        assert_eq!(two("o/s#2"), "o/s#2");
    }
}
