use std::io::Write;
use std::sync::atomic::{AtomicU8, Ordering};

use comfy_table::{ContentArrangement, Table, presets};
use serde::Serialize;
use vett_api::{
    ErrorBody, ErrorEnvelope, IssueDto, ItemStateDto, ListDto, ProjectDto, PullRequestDto,
    WarningDto, WorktreeDto,
};

/// The exit code of a command that reported its own outcome (e.g. a bulk post's results
/// document) and still did not fully succeed; 0 unless set.
static EXIT_CODE: AtomicU8 = AtomicU8::new(0);

/// Makes a successful return exit with `code`: the command already printed what happened.
pub fn set_exit_code(code: u8) {
    EXIT_CODE.store(code, Ordering::Relaxed);
}

pub fn exit_code() -> u8 {
    EXIT_CODE.load(Ordering::Relaxed)
}

/// Writes one line to stdout. A closed pipe (`| head`) is a quiet success.
pub fn emit(line: &str) {
    let mut out = std::io::stdout().lock();
    let result = writeln!(out, "{line}").and_then(|()| out.flush());
    if let Some(code) = write_outcome(&result) {
        std::process::exit(code);
    }
}

/// `Some(exit code)` when a stdout write failed and the process should stop.
fn write_outcome(result: &std::io::Result<()>) -> Option<i32> {
    match result {
        Ok(()) => None,
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Some(0),
        Err(e) => {
            eprintln!("error: cannot write to stdout: {e}");
            Some(1)
        }
    }
}

pub fn print_json<T: Serialize + ?Sized>(value: &T) {
    out!(
        "{}",
        serde_json::to_string_pretty(value).expect("output serializes")
    );
}

pub fn print_error(body: &ErrorBody, json: bool) {
    if json {
        print_json(&ErrorEnvelope {
            error: body.clone(),
        });
    } else {
        eprintln!("error: {}", body.message);
        if let Some(hint) = &body.hint {
            eprintln!("  hint: {hint}");
        }
    }
}

pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub fn fmt_uptime(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    match (d, h, m) {
        (0, 0, 0) => format!("{secs}s"),
        (0, 0, m) => format!("{m}m"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

pub(crate) fn table(header: &[&str]) -> Table {
    let mut t = Table::new();
    t.load_style(presets::NOTHING)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(header.to_vec());
    t
}

fn warnings(warnings: &[WarningDto]) {
    for w in warnings {
        eprintln!("warning: {}: {}", w.repo, w.message);
        if let Some(hint) = &w.hint {
            eprintln!("  hint: {hint}");
        }
    }
}

fn state(s: ItemStateDto, draft: bool) -> &'static str {
    match (s, draft) {
        (ItemStateDto::Open, true) => "draft",
        (ItemStateDto::Open, false) => "open",
        (ItemStateDto::Closed, _) => "closed",
        (ItemStateDto::Merged, _) => "merged",
    }
}

/// The board Status column: the Status name, or `-` when on no board.
fn board(status: Option<&vett_api::BoardStatusDto>) -> String {
    status.map_or_else(|| "-".to_string(), |s| s.name.clone())
}

/// An issue's sub-issue parent and open blockers, e.g. `blocked by #9,#10; parent #7`.
fn links_cell(parent: Option<u64>, blocked_by: &[u64]) -> String {
    let mut parts = Vec::new();
    if !blocked_by.is_empty() {
        let list: Vec<String> = blocked_by.iter().map(|n| format!("#{n}")).collect();
        parts.push(format!("blocked by {}", list.join(",")));
    }
    if let Some(p) = parent {
        parts.push(format!("parent #{p}"));
    }
    if parts.is_empty() {
        "-".to_string()
    } else {
        parts.join("; ")
    }
}

fn day(rfc3339: &str) -> &str {
    rfc3339.get(..10).unwrap_or(rfc3339)
}

/// What a pull request of yours waits on you for: who requested changes (their latest
/// verdict) and how many review threads are unresolved; `-` when nothing.
fn needs_action_cell(p: &PullRequestDto) -> String {
    let mut parts = Vec::new();
    let changes = p
        .review_status
        .as_ref()
        .map_or(&[][..], |r| r.changes_requested_by.as_slice());
    if !changes.is_empty() {
        parts.push(format!("changes: {}", changes.join(",")));
    }
    match p.unresolved_threads {
        Some(1) => parts.push("1 thread".to_string()),
        Some(n) if n > 1 => parts.push(format!("{n} threads")),
        _ => {}
    }
    if parts.is_empty() {
        "-".to_string()
    } else {
        parts.join("; ")
    }
}

/// `mine` (`vett list my-prs`) adds a REVIEWS column of what needs your action.
pub fn prs(json: bool, list: &ListDto<PullRequestDto>, mine: bool) {
    if json {
        return print_json(list);
    }
    warnings(&list.warnings);
    if list.items.is_empty() {
        return out!("No pull requests.");
    }
    let mut header = vec!["REPO", "#", "TITLE", "AUTHOR", "STATE", "STATUS"];
    if mine {
        header.push("REVIEWS");
    }
    header.push("UPDATED");
    let mut t = table(&header);
    for p in &list.items {
        let mut row = vec![
            p.repo.clone(),
            p.number.to_string(),
            truncate(&p.title, 60),
            p.author.clone(),
            state(p.state, p.draft).to_string(),
            board(p.board_status.as_ref()),
        ];
        if mine {
            row.push(needs_action_cell(p));
        }
        row.push(day(&p.updated_at).to_string());
        t.add_row(row);
    }
    out!("{t}");
}

pub fn issues(json: bool, list: &ListDto<IssueDto>) {
    if json {
        return print_json(list);
    }
    warnings(&list.warnings);
    if list.items.is_empty() {
        return out!("No issues.");
    }
    let mut t = table(&[
        "REPO",
        "#",
        "TITLE",
        "ASSIGNEES",
        "STATE",
        "STATUS",
        "LINKS",
        "UPDATED",
    ]);
    for i in &list.items {
        t.add_row(vec![
            i.repo.clone(),
            i.number.to_string(),
            truncate(&i.title, 60),
            if i.assignees.is_empty() {
                "-".to_string()
            } else {
                i.assignees.join(",")
            },
            state(i.state, false).to_string(),
            board(i.board_status.as_ref()),
            links_cell(i.parent, &i.blocked_by),
            day(&i.updated_at).to_string(),
        ]);
    }
    out!("{t}");
}

pub fn milestones(json: bool, list: &ListDto<vett_api::MilestoneDto>) {
    if json {
        return print_json(list);
    }
    warnings(&list.warnings);
    if list.items.is_empty() {
        return out!("No milestones.");
    }
    let mut t = table(&[
        "REPO", "#", "TITLE", "DUE", "OPEN", "P0/P1", "CLOSED", "DONE", "STATE",
    ]);
    for m in &list.items {
        t.add_row(vec![
            m.repo.clone(),
            m.number.to_string(),
            truncate(&m.title, 50),
            m.due_on.as_deref().map_or("-", day).to_string(),
            m.open_issues.to_string(),
            m.open_high_priority
                .map_or_else(|| "-".to_string(), |n| n.to_string()),
            m.closed_issues.to_string(),
            format!("{}%", m.percent_complete),
            match m.state {
                vett_api::MilestoneStateDto::Open => "open",
                vett_api::MilestoneStateDto::Closed => "closed",
            }
            .to_string(),
        ]);
    }
    out!("{t}");
}

pub fn labels(json: bool, list: &ListDto<vett_api::LabelDto>) {
    if json {
        return print_json(list);
    }
    warnings(&list.warnings);
    if list.items.is_empty() {
        return out!("No labels.");
    }
    let mut t = table(&["REPO", "NAME", "COLOR", "DESCRIPTION"]);
    for l in &list.items {
        t.add_row(vec![
            l.repo.clone(),
            l.name.clone(),
            format!("#{}", l.color),
            truncate(&l.description, 60),
        ]);
    }
    out!("{t}");
}

pub fn worktrees(json: bool, list: &ListDto<WorktreeDto>) {
    if json {
        return print_json(list);
    }
    warnings(&list.warnings);
    if list.items.is_empty() {
        return out!("No worktrees.");
    }
    let mut t = table(&["PROJECT", "BRANCH", "HEAD", "TRD", "PATH"]);
    for w in &list.items {
        t.add_row(vec![
            w.project.clone(),
            w.branch.clone().unwrap_or_else(|| "(detached)".to_string()),
            w.head.chars().take(8).collect(),
            if w.managed { "yes" } else { "-" }.to_string(),
            w.path.clone(),
        ]);
    }
    out!("{t}");
}

/// `claude 12345 (2h, task fix-login)`, `idle` without sessions, `?` when the scan failed.
pub fn agents_cell(agents: Option<&[vett_api::AgentDto]>, now: jiff::Timestamp) -> String {
    let Some(agents) = agents else {
        return "?".to_string();
    };
    if agents.is_empty() {
        return "idle".to_string();
    }
    agents
        .iter()
        .map(|a| {
            let age = fmt_age(age_between(&a.started, now));
            let mut details = vec![age];
            if let Some(t) = &a.vett_task {
                details.push(format!("task {t}"));
            }
            if let Some(status) = &a.status {
                details.push(status.clone());
            }
            format!("{} {} ({})", a.launcher, a.pid, details.join(", "))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn age_between(rfc3339: &str, now: jiff::Timestamp) -> u64 {
    rfc3339.parse::<jiff::Timestamp>().map_or(0, |t| {
        u64::try_from(now.as_second() - t.as_second()).unwrap_or(0)
    })
}

/// `42s`, `5m`, `3h`, `2d`.
fn fmt_age(secs: u64) -> String {
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

pub fn worktree_map(json: bool, map: &vett_api::WorktreeMapDto) {
    if json {
        return print_json(map);
    }
    warnings(&map.warnings);
    if let Some(e) = &map.agents_error {
        eprintln!("warning: cannot tell which agents run where: {}", e.message);
    }
    if map.items.is_empty() {
        return out!("No worktrees.");
    }
    let now = jiff::Timestamp::now();
    let mut t = table(&[
        "PROJECT", "PATH", "BRANCH", "KIND", "DIRTY", "AGENTS", "STATUS",
    ]);
    for w in &map.items {
        let status = match (w.suggestion.as_deref(), w.suggestion_reason.as_deref()) {
            (Some("removable"), Some(reason)) => format!("removable ({reason})"),
            (Some("removable"), None) => "removable".to_string(),
            (Some("probably_done"), Some(reason)) => format!("probably done ({reason})"),
            (Some("probably_done"), None) => "probably done".to_string(),
            _ => String::new(),
        };
        t.add_row(vec![
            w.project.clone(),
            w.path.clone(),
            w.branch.clone().unwrap_or_else(|| {
                format!("detached {}", w.head.chars().take(8).collect::<String>())
            }),
            if w.missing {
                format!("{} (missing)", w.kind)
            } else {
                w.kind.clone()
            },
            match w.dirty {
                Some(true) => "*",
                Some(false) => "",
                None => "?",
            }
            .to_string(),
            agents_cell(w.agents.as_deref(), now),
            status,
        ]);
    }
    out!("{t}");
}

pub fn worktree_du(json: bool, list: &vett_api::ListDto<vett_api::DiskUsageDto>) {
    use vett_api::units::human_bytes;
    if json {
        return print_json(list);
    }
    warnings(&list.warnings);
    if list.items.is_empty() {
        return out!("No worktrees.");
    }
    let mut rows: Vec<&vett_api::DiskUsageDto> = list.items.iter().collect();
    rows.sort_by_key(|d| std::cmp::Reverse(d.total_bytes));
    let mut t = table(&["PROJECT", "PATH", "KIND", "SIZE", "BUILD"]);
    let (mut total, mut build) = (0u64, 0u64);
    for d in rows {
        total = total.saturating_add(d.total_bytes);
        build = build.saturating_add(d.build_bytes);
        let kind = match (&d.task, d.missing) {
            (_, true) => format!("{} (missing)", d.kind),
            (Some(task), false) => format!("task {task}"),
            (None, false) => d.kind.clone(),
        };
        t.add_row(vec![
            d.project.clone(),
            d.path.clone(),
            kind,
            human_bytes(d.total_bytes),
            if d.build_bytes == 0 {
                String::new()
            } else {
                human_bytes(d.build_bytes)
            },
        ]);
    }
    out!("{t}");
    out!(
        "Total {} ({} build output).",
        human_bytes(total),
        human_bytes(build)
    );
}

pub fn projects(json: bool, projects: &[ProjectDto]) {
    if json {
        return print_json(projects);
    }
    if projects.is_empty() {
        return out!("No projects registered. Run `vett project add` inside a repository.");
    }
    let mut t = table(&["NAME", "REPO", "BRANCH", "ROOT"]);
    for p in projects {
        t.add_row(vec![
            p.name.clone(),
            if p.repo.is_empty() {
                "(local)".to_string()
            } else {
                p.repo.clone()
            },
            p.default_branch.clone(),
            p.root.clone(),
        ]);
    }
    out!("{t}");
}

pub fn tasks(json: bool, tasks: &[vett_api::TaskDto]) {
    if json {
        return print_json(tasks);
    }
    if tasks.is_empty() {
        return out!("No tasks. Create one with `vett task new <name>`.");
    }
    let mut t = table(&[
        "PROJECT", "TASK", "PRIORITY", "STATUS", "KIND", "BRANCH", "CREATED",
    ]);
    for task in tasks {
        t.add_row(vec![
            task.project.clone(),
            task.slug.clone(),
            task.priority.clone(),
            task.status.clone(),
            task.kind.clone(),
            task.branch.clone(),
            day(&task.created_at).to_string(),
        ]);
    }
    out!("{t}");
}

/// 0 for `urgent` up to 3 for `low`; an unknown priority sorts with `normal`.
pub fn priority_rank(priority: &str) -> usize {
    vett_api::PRIORITIES
        .iter()
        .position(|p| *p == priority)
        .unwrap_or(2)
}

/// Most urgent first, then most recently updated.
pub fn sort_tasks_by_priority(tasks: &mut [vett_api::TaskDto]) {
    let updated = |t: &vett_api::TaskDto| t.updated_at.parse::<jiff::Timestamp>().ok();
    tasks.sort_by(|a, b| {
        priority_rank(&a.priority)
            .cmp(&priority_rank(&b.priority))
            .then_with(|| updated(b).cmp(&updated(a)))
            .then_with(|| a.slug.cmp(&b.slug))
    });
}

pub fn task(json: bool, task: &vett_api::TaskDto) {
    if json {
        return print_json(task);
    }
    out!("{} ({})", task.name, task.slug);
    out!("  project:  {}", task.project);
    out!("  status:   {}", task.status);
    out!("  priority: {}", task.priority);
    out!("  kind:     {}", task.kind);
    out!("  owner:    {}", task.owner.as_deref().unwrap_or("-"));
    out!("  branch:   {} (from {})", task.branch, task.base);
    out!("  worktree: {}", task.worktree);
    if !task.owned_paths.is_empty() {
        out!("  owns:     {}", task.owned_paths.join(", "));
    }
    out!("  id:       {}", task.id);
}

/// Writes text to stdout as-is (no newline added). A closed pipe is a quiet success.
pub fn emit_raw(text: &str) {
    if text.is_empty() {
        return;
    }
    let mut out = std::io::stdout().lock();
    let result = out.write_all(text.as_bytes()).and_then(|()| out.flush());
    if let Some(code) = write_outcome(&result) {
        std::process::exit(code);
    }
}

pub fn builds(json: bool, builds: &[vett_api::BuildDto]) {
    if json {
        return print_json(builds);
    }
    if builds.is_empty() {
        return out!("No builds.");
    }
    let mut t = table(&[
        "BUILD", "STATE", "PRIORITY", "PROJECT", "TARGET", "QUEUED", "COMMAND", "NOTE",
    ]);
    for b in builds {
        let note = match (b.state.as_str(), b.exit_code) {
            ("queued", _) => b.waiting.clone().unwrap_or_default(),
            (_, Some(code)) if code != 0 => format!("exit {code}"),
            _ => b.reason.clone().unwrap_or_default(),
        };
        t.add_row(vec![
            b.short_id.clone(),
            b.state.clone(),
            b.priority.clone(),
            b.project.clone().unwrap_or_else(|| "-".to_string()),
            if b.fallback.is_some() {
                format!("{} (ran local)", b.target)
            } else {
                b.target.clone()
            },
            b.queued_at.get(11..19).unwrap_or(&b.queued_at).to_string(),
            truncate(&b.command, 50),
            note,
        ]);
    }
    out!("{t}");
}

/// Seconds since an RFC 3339 timestamp, 0 when it is in the future or unparseable.
fn age_secs(rfc3339: &str) -> u64 {
    rfc3339.parse::<jiff::Timestamp>().map_or(0, |t| {
        u64::try_from(jiff::Timestamp::now().as_second() - t.as_second()).unwrap_or(0)
    })
}

pub fn review_requests(json: bool, list: &ListDto<vett_api::ReviewRequestDto>) {
    if json {
        return print_json(list);
    }
    warnings(&list.warnings);
    if list.items.is_empty() {
        return out!("No pull requests are waiting for your review.");
    }
    let mut t = table(&["#", "REPO", "TITLE", "AUTHOR", "AGE", "REVIEW"]);
    for r in &list.items {
        let title = if r.is_draft {
            format!("{} (draft PR)", r.title)
        } else {
            r.title.clone()
        };
        let review = r.review.as_ref().map_or_else(
            || "-".to_string(),
            |x| format!("{} {}", x.state, x.short_id),
        );
        t.add_row(vec![
            r.number.to_string(),
            r.repo.clone(),
            truncate(&title, 60),
            r.author.clone(),
            fmt_uptime(age_secs(&r.updated_at)),
            review,
        ]);
    }
    out!("{t}");
}

/// Reviews, for `list` and `start`. `existing` says which rows get a deduplicated note.
pub fn reviews(
    json: bool,
    runs: &[vett_api::ReviewDto],
    existing: impl Fn(&vett_api::ReviewDto) -> bool,
) {
    if json {
        return print_json(runs);
    }
    if runs.is_empty() {
        return out!("No reviews.");
    }
    out!("{}", reviews_table(runs, existing, crate::style::color()));
}

/// The table of `vett review list` and `vett review start`. A drafted or posted run shows its
/// verdict symbol next to its state, coloured when `color`.
pub fn reviews_table(
    runs: &[vett_api::ReviewDto],
    existing: impl Fn(&vett_api::ReviewDto) -> bool,
    color: bool,
) -> String {
    reviews_table_of(runs, existing, color).to_string()
}

/// The table, fitted to the terminal's width like the others; without `color` no cell has
/// a colour, so nothing is styled even on a terminal.
fn reviews_table_of(
    runs: &[vett_api::ReviewDto],
    existing: impl Fn(&vett_api::ReviewDto) -> bool,
    color: bool,
) -> Table {
    use comfy_table::Cell;
    let mut t = table(&[
        "REVIEW", "PR", "STATE", "", "EFFORT", "GUIDE", "QUEUED", "NOTE",
    ]);
    if color {
        t.enforce_styling();
    }
    for r in runs {
        let note = if existing(r) {
            "deduplicated: already exists".to_string()
        } else {
            r.reason.clone().unwrap_or_default()
        };
        let verdict = match crate::style::run_verdict(r) {
            Some((symbol, fg)) if color => Cell::new(symbol).fg(fg),
            Some((symbol, _)) => Cell::new(symbol),
            None => Cell::new(""),
        };
        t.add_row(vec![
            Cell::new(&r.short_id),
            Cell::new(format!("{}#{}", r.repo, r.number)),
            Cell::new(&r.state),
            verdict,
            Cell::new(&r.effort),
            Cell::new(guide_cell(r.guide.as_ref())),
            Cell::new(
                r.queued_at
                    .get(..19)
                    .unwrap_or(&r.queued_at)
                    .replace('T', " "),
            ),
            Cell::new(truncate(&note, 60)),
        ]);
    }
    t
}

/// A run's guide in a table: its file name, or `-`.
fn guide_cell(guide: Option<&vett_api::ReviewGuideDto>) -> String {
    guide.map_or_else(
        || "-".to_string(),
        |g| truncate(g.path.rsplit('/').next().unwrap_or(&g.path), 30),
    )
}

/// `power.keep_awake` for `vett status`: e.g. `held (while_busy): 2 reviews running`.
pub fn keep_awake(k: &vett_api::KeepAwakeDto) -> String {
    match (k.active, k.reason.as_deref()) {
        (true, Some(reason)) => format!("kept awake ({}): {reason}", k.mode),
        (true, None) => format!("kept awake ({})", k.mode),
        (false, _) if k.mode == "off" => "not kept awake (off)".to_string(),
        (false, _) => format!("not kept awake ({}, idle)", k.mode),
    }
}

/// Cost totals as a table, the total last.
pub fn cost_table(r: &vett_api::CostReportDto) -> Table {
    let mut t = table(&[
        &r.by.to_uppercase(),
        "CALLS",
        "COST",
        "INPUT",
        "OUTPUT",
        "CACHE READ",
        "CACHE WRITE",
    ]);
    for row in r.rows.iter().chain(std::iter::once(&r.total)) {
        t.add_row(vec![
            row.key.clone(),
            row.calls.to_string(),
            format!("${:.2}", row.cost_usd),
            row.input_tokens.to_string(),
            row.output_tokens.to_string(),
            row.cache_read_tokens.to_string(),
            row.cache_write_tokens.to_string(),
        ]);
    }
    t
}

#[cfg(test)]
mod tests {
    use super::{
        agents_cell, fmt_uptime, guide_cell, links_cell, needs_action_cell, truncate, write_outcome,
    };

    #[test]
    fn links_cell_marks_blockers_then_parent() {
        assert_eq!(links_cell(None, &[]), "-");
        assert_eq!(links_cell(Some(7), &[]), "parent #7");
        assert_eq!(links_cell(None, &[9, 10]), "blocked by #9,#10");
        assert_eq!(links_cell(Some(7), &[9]), "blocked by #9; parent #7");
    }

    fn my_pr(changes_by: &[&str], threads: Option<u32>) -> vett_api::PullRequestDto {
        serde_json::from_value(serde_json::json!({
            "repo": "acme/widget", "number": 7, "title": "t", "author": "me",
            "state": "open", "draft": false, "url": "u", "head_ref": "b",
            "updated_at": "2026-12-04T10:00:00Z",
            "review_status": {
                "status": if changes_by.is_empty() { "approved" } else { "changes_requested" },
                "comments": 4,
                "changes_requested_by": changes_by,
                "approved_by": ["carol"],
            },
            "unresolved_threads": threads,
        }))
        .unwrap()
    }

    #[test]
    fn needs_action_shows_only_change_requests_and_unresolved_threads() {
        assert_eq!(needs_action_cell(&my_pr(&[], Some(0))), "-");
        assert_eq!(needs_action_cell(&my_pr(&[], None)), "-");
        assert_eq!(needs_action_cell(&my_pr(&[], Some(2))), "2 threads");
        assert_eq!(needs_action_cell(&my_pr(&[], Some(1))), "1 thread");
        assert_eq!(
            needs_action_cell(&my_pr(&["alice", "bob"], Some(1))),
            "changes: alice,bob; 1 thread"
        );
    }

    #[test]
    fn agents_cell_shows_idle_unknown_and_sessions() {
        let now: jiff::Timestamp = "2026-12-04T12:00:00Z".parse().unwrap();
        assert_eq!(agents_cell(None, now), "?");
        assert_eq!(agents_cell(Some(&[]), now), "idle");
        let agents = [
            vett_api::AgentDto {
                pid: 12345,
                started: "2026-12-04T10:00:00Z".into(),
                vett_task: Some("fix-login".into()),
                launcher: "claude".into(),
                status: None,
            },
            vett_api::AgentDto {
                pid: 7,
                started: "2026-12-04T11:55:00Z".into(),
                vett_task: None,
                launcher: "vscode-codex".into(),
                status: Some("active".into()),
            },
        ];
        assert_eq!(
            agents_cell(Some(&agents), now),
            "claude 12345 (2h, task fix-login), vscode-codex 7 (5m, active)"
        );
    }

    fn run(short: &str, state: &str, verdict: Option<&str>) -> vett_api::ReviewDto {
        serde_json::from_value(serde_json::json!({
            "id": format!("0192aaaa-bbbb-7ccc-8ddd-0000{short}"), "short_id": short,
            "project": "widget", "project_id": "p", "repo": "acme/widget", "number": 7,
            "title": "t", "author": "a", "url": "u", "base_ref": "main", "head_sha": "abc",
            "effort": "medium", "state": state, "reason": null,
            "queued_at": "2026-11-26T10:00:00Z", "started_at": null, "finished_at": null,
            "posted_at": null, "log": "/l",
            "draft": verdict.map(|v| serde_json::json!({ "verdict": v, "summary": "s", "comments": [] })),
        }))
        .unwrap()
    }

    #[test]
    fn review_tables_mark_verdicts_with_and_without_colour() {
        let runs = vec![
            run("aaaaaaaa", "drafted", Some("request_changes")),
            run("bbbbbbbb", "posted", Some("approve")),
            run("cccccccc", "drafted", Some("comment")),
            run("dddddddd", "running", Some("approve")),
            run("eeeeeeee", "posted", None),
        ];
        let plain = super::reviews_table(&runs, |_| false, false);
        assert!(!plain.contains('\u{1b}'), "{plain}");
        let line =
            |text: &str, id: &str| text.lines().find(|l| l.contains(id)).unwrap().to_string();
        assert!(line(&plain, "aaaaaaaa").contains("drafted  ✘"), "{plain}");
        assert!(line(&plain, "bbbbbbbb").contains("posted   ✔"), "{plain}");
        assert!(line(&plain, "cccccccc").contains("drafted  ●"), "{plain}");
        for id in ["dddddddd", "eeeeeeee"] {
            let l = line(&plain, id);
            assert!(
                !l.contains('✔') && !l.contains('✘') && !l.contains('●'),
                "{l}"
            );
        }

        let colored = super::reviews_table(&runs, |_| false, true);
        // crossterm's colours: 9 red, 10 green, 11 yellow (bright).
        let red = line(&colored, "aaaaaaaa");
        assert!(
            red.contains('✘') && red.contains("\u{1b}[38;5;9m"),
            "{red:?}"
        );
        let green = line(&colored, "bbbbbbbb");
        assert!(green.contains("\u{1b}[38;5;10m"), "{green:?}");
        let yellow = line(&colored, "cccccccc");
        assert!(yellow.contains("\u{1b}[38;5;11m"), "{yellow:?}");
        assert!(!line(&colored, "dddddddd").contains('\u{1b}'));

        // Width detection stays on, and without colour nothing is styled even where
        // comfy-table would style (a terminal; forced here).
        let mut t = super::reviews_table_of(&runs, |_| false, false);
        // comfy-table has no getter for `force_no_tty`; its Debug shows the flag.
        assert!(
            format!("{t:?}").contains("no_tty: false"),
            "width detection disabled"
        );
        let text = t.enforce_styling().to_string();
        assert!(!text.contains('\u{1b}'), "{text:?}");
        assert!(line(&text, "aaaaaaaa").contains('✘'));
    }

    #[test]
    fn guide_cells_show_the_file_name() {
        assert_eq!(guide_cell(None), "-");
        let g = vett_api::ReviewGuideDto {
            path: ".claude/agents/pr-reviewer.md".into(),
            size: 9,
        };
        assert_eq!(guide_cell(Some(&g)), "pr-reviewer.md");
    }

    #[test]
    fn broken_pipe_is_a_quiet_success() {
        let broken = Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe));
        assert_eq!(write_outcome(&broken), Some(0));
        assert_eq!(write_outcome(&Ok(())), None);
        let other = Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        assert_eq!(write_outcome(&other), Some(1));
    }

    #[test]
    fn truncates_on_char_boundaries() {
        assert_eq!(truncate("short", 60), "short");
        let long = "🐛".repeat(70);
        let cut = truncate(&long, 60);
        assert_eq!(cut.chars().count(), 60);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn formats_uptime() {
        assert_eq!(fmt_uptime(42), "42s");
        assert_eq!(fmt_uptime(3 * 60 + 5), "3m");
        assert_eq!(fmt_uptime(2 * 3600 + 7 * 60), "2h 7m");
        assert_eq!(fmt_uptime(3 * 86400 + 3600), "3d 1h");
    }
}
